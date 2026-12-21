//! Distributed OpenTelemetry GenAI Trace Continuity & Privacy Test (Phase 2 Step 2.5).

use std::sync::Arc;

use axum::routing::{get, post};
use axum::{Json, Router};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
    ContentDigest, GrantId, IdempotencyKey, TaskId, TaskTransitionTrigger, ToolId, ToolKind,
    ToolReplayPolicy, ToolSideEffectClass, ToolSpec, ToolTrustLevel, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    compute_tool_definition_digest, GatewayConfig, LlmGateway, PricingTable, RateLimitConfig,
    RateLimitShaper, SecretVault, ToolGateway, ToolGatewayConfig,
};
use orbit_observability::build_in_memory_otel_layer;
use orbit_state::{LocalArtifactStore, SqliteStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::json;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use uuid::Uuid;

async fn mock_llm() -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-otel",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "SECRET_RESPONSE_BODY_DO_NOT_EXPORT" }
            }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 7 }
        })),
    )
}

async fn mock_http_tool() -> (StatusCode, Json<serde_json::Value>) {
    (StatusCode::OK, Json(json!({ "ok": true })))
}

#[tokio::test]
async fn otel_genai_spans_share_trace_id_and_redact_content() {
    let (otel_layer, exporter, provider) = build_in_memory_otel_layer("orbit-test");
    let _ = tracing_subscriber::registry().with(otel_layer).try_init();

    let mock_app = Router::new()
        .route("/chat/completions", post(mock_llm))
        .route("/tool", get(mock_http_tool).post(mock_http_tool));
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });

    let dir = TempDir::new().unwrap();
    let store: Arc<dyn orbit_state::StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("otel.db"), false)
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
            Arc::clone(&vault),
            shaper,
            PricingTable::default(),
        )
        .unwrap(),
    );
    let tool_gw = Arc::new(
        ToolGateway::new(
            Arc::clone(&store),
            Arc::clone(&artifacts),
            vault,
            ToolGatewayConfig::default(),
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
        tool_gateway: Some(tool_gw),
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
    let shut = CancellationToken::new();
    let srv_shut = shut.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { srv_shut.cancelled().await })
            .await;
    });

    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("gpt-4o-mini", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();

    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "otel-agent".into(),
            runtime: "mock".into(),
            entrypoint: "otel:run".into(),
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
            idempotency_key: IdempotencyKey::new(format!("otel-{task_id}")).unwrap(),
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

    let tool_schema = json!({"type": "object"});
    store
        .register_tool(&ToolSpec {
            tool_id: ToolId::from_uuid(Uuid::new_v4()),
            name: "otel_http_tool".into(),
            kind: ToolKind::Http,
            description: "OTel test tool".into(),
            input_schema_json: serde_json::to_string(&tool_schema).unwrap(),
            pinned_definition_digest: compute_tool_definition_digest(
                "otel_http_tool",
                "OTel test tool",
                &tool_schema,
            )
            .unwrap(),
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: Some(format!("http://{mock_addr}/tool")),
            root_dir: None,
            quarantined: false,
            timeout_ms: 5000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    let trace_id = "4bf92f3577b34da6a3ce929d0e0e4736";
    let traceparent = format!("00-{trace_id}-00f067aa0ba902b7-01");

    let client = Client::builder(TokioExecutor::new()).build_http();

    // Call LLM gateway with traceparent
    let llm_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{addr}/v1/llm/chat/completions"))
        .header("content-type", "application/json")
        .header("traceparent", &traceparent)
        .header("x-orbit-task-id", task_id.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "llm_1")
        .body(Full::new(Bytes::from(
            serde_json::to_vec(&json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "SECRET_PROMPT_DO_NOT_EXPORT"}]
            }))
            .unwrap(),
        )))
        .unwrap();
    let llm_resp = client.request(llm_req).await.unwrap();
    assert_eq!(llm_resp.status(), StatusCode::OK);
    let _ = llm_resp.into_body().collect().await.unwrap();

    // Call Tool gateway with same traceparent
    let tool_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{addr}/v1/tools/invoke"))
        .header("content-type", "application/json")
        .header("traceparent", &traceparent)
        .header("x-orbit-task-id", task_id.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .body(Full::new(Bytes::from(
            serde_json::to_vec(&json!({
                "tool_name": "otel_http_tool",
                "step_key": "tool_1",
                "arguments": {}
            }))
            .unwrap(),
        )))
        .unwrap();
    let tool_resp = client.request(tool_req).await.unwrap();
    assert_eq!(tool_resp.status(), StatusCode::OK);
    let _ = tool_resp.into_body().collect().await.unwrap();

    shut.cancel();
    let _ = provider.force_flush();
    let spans = exporter.get_finished_spans().unwrap();

    let llm_span = spans
        .iter()
        .find(|s| s.name == "orbit.llm.chat")
        .expect("missing orbit.llm.chat span");
    let tool_span = spans
        .iter()
        .find(|s| s.name == "orbit.tool.execute")
        .expect("missing orbit.tool.execute span");

    // Same W3C trace_id across HTTP, LLM, and Tool spans
    assert_eq!(llm_span.span_context.trace_id().to_string(), trace_id);
    assert_eq!(tool_span.span_context.trace_id().to_string(), trace_id);

    // GenAI semantic convention attributes populated
    let llm_attrs: Vec<(String, String)> = llm_span
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_string(), kv.value.as_str().to_string()))
        .collect();
    assert!(llm_attrs
        .iter()
        .any(|(k, v)| k == "gen_ai.operation.name" && v == "chat"));
    assert!(llm_attrs
        .iter()
        .any(|(k, v)| k == "gen_ai.request.model" && v == "gpt-4o-mini"));
    assert!(llm_attrs
        .iter()
        .any(|(k, v)| k == "gen_ai.usage.input_tokens" && v == "11"));

    let tool_attrs: Vec<(String, String)> = tool_span
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_string(), kv.value.as_str().to_string()))
        .collect();
    assert!(tool_attrs
        .iter()
        .any(|(k, v)| k == "gen_ai.operation.name" && v == "execute_tool"));
    assert!(tool_attrs
        .iter()
        .any(|(k, v)| k == "gen_ai.tool.name" && v == "otel_http_tool"));

    // Raw prompt/response text must NOT appear in exported span attributes
    for span in &spans {
        for kv in &span.attributes {
            let val = kv.value.as_str();
            assert!(!val.contains("SECRET_PROMPT_DO_NOT_EXPORT"));
            assert!(!val.contains("SECRET_RESPONSE_BODY_DO_NOT_EXPORT"));
        }
    }

    let _ = provider.shutdown();
}
