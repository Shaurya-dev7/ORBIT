use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::extract::State as AxumState;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_api::{build_router, AppState, AuthConfig, OpsRuntimeState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
    ContentDigest, GrantId, IdempotencyKey, TaintState, TaskId, TaskTransitionTrigger,
    WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::{PublishTopicRequest, PublishTopicResponse};
use orbit_state::{LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::json;
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Clone)]
struct MockUpstreamState {
    chat_hits: Arc<Mutex<u32>>,
    embed_hits: Arc<Mutex<u32>>,
    last_chat_body: Arc<Mutex<Option<serde_json::Value>>>,
    responses: Arc<Mutex<VecDeque<serde_json::Value>>>,
}

impl MockUpstreamState {
    fn new(items: Vec<serde_json::Value>) -> Self {
        Self {
            chat_hits: Arc::new(Mutex::new(0)),
            embed_hits: Arc::new(Mutex::new(0)),
            last_chat_body: Arc::new(Mutex::new(None)),
            responses: Arc::new(Mutex::new(VecDeque::from(items))),
        }
    }
}

async fn mock_chat(
    AxumState(state): AxumState<MockUpstreamState>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    *state.chat_hits.lock().unwrap() += 1;
    *state.last_chat_body.lock().unwrap() = Some(body.clone());
    if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
        return (
            StatusCode::OK,
            Json(json!({
                "id": "chatcmpl-stream-unused",
                "model": "gpt-4o-mini",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": "ok" }, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
            })),
        );
    }
    let next = state
        .responses
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| {
            json!({
                "id": "chatcmpl-mock",
                "model": "gpt-4o-mini",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": "Responses OK" }, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 15, "completion_tokens": 8, "total_tokens": 23 }
            })
        });
    (StatusCode::OK, Json(next))
}

async fn mock_embeddings(
    AxumState(state): AxumState<MockUpstreamState>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    *state.embed_hits.lock().unwrap() += 1;
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("text-embedding-3-small");
    (
        StatusCode::OK,
        Json(json!({
            "object": "list",
            "model": model,
            "data": [{ "object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3, 0.4] }],
            "usage": { "prompt_tokens": 8, "total_tokens": 8 }
        })),
    )
}

struct TestServer {
    _dir: TempDir,
    base_url: String,
    store: Arc<SqliteStore>,
    upstream_state: MockUpstreamState,
    handle: tokio::task::JoinHandle<()>,
    up_handle: tokio::task::JoinHandle<()>,
}

impl TestServer {
    async fn start(items: Vec<serde_json::Value>) -> Self {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("opt_b.db");
        let art_path = dir.path().join("artifacts");
        let store = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
        let artifacts = Arc::new(LocalArtifactStore::new(&art_path));
        let upstream_state = MockUpstreamState::new(items);

        let up_app = Router::new()
            .route("/v1/chat/completions", post(mock_chat))
            .route("/v1/embeddings", post(mock_embeddings))
            .with_state(upstream_state.clone());
        let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        let up_handle = tokio::spawn(async move {
            let _ = axum::serve(up_listener, up_app).await;
        });

        let vault = Arc::new(SecretVault::new());
        let dyn_store: Arc<dyn StateStore> = store.clone();
        let dyn_art: Arc<dyn orbit_state::ArtifactStore> = artifacts.clone();

        let gw = Arc::new(
            LlmGateway::new(
                dyn_store.clone(),
                GatewayConfig {
                    upstream_url: format!("http://{up_addr}/v1"),
                    provider_name: "openai".to_string(),
                    request_timeout_ms: 10_000,
                    ..Default::default()
                },
                vault,
                Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
                PricingTable::default(),
            )
            .unwrap()
            .with_artifacts(dyn_art.clone()),
        );
        let sup_cfg = SupervisorConfig::new(
            "orbit_mock_worker".into(),
            default_ipc_address(dir.path(), Uuid::new_v4()),
        );
        let supervisor = Supervisor::new(dyn_store.clone(), sup_cfg).handle();

        let app = build_router(AppState {
            store: dyn_store,
            artifacts: dyn_art,
            supervisor,
            gateway: Some(gw),
            tool_gateway: None,
            planner: None,
            context_builder: None,
            verifier: None,
            api_key: None,
            auth_config: AuthConfig::default(),
            ui_dir: None,
            cors_origins: Vec::new(),
            draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            ops: Arc::new(OpsRuntimeState::default()),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Self {
            _dir: dir,
            base_url: format!("http://{addr}"),
            store,
            upstream_state,
            handle,
            up_handle,
        }
    }

    async fn create_running_task(
        &self,
        wf: WorkflowId,
        aid: AgentId,
        idem: &str,
        auto_steer_topics: Vec<String>,
    ) -> TaskId {
        let now = OffsetDateTime::now_utc();
        let tid = TaskId::from_uuid(Uuid::new_v4());
        let mut caps = CapabilitySet::new();
        let _ = caps.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
            expires_at: now + TimeDuration::hours(1),
            revoked: false,
            bound_params: Default::default(),
        });
        let digest = ContentDigest::new("0".repeat(64)).unwrap();
        self.store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf,
                agent_id: aid,
                agent_version: "1.0.0".to_string(),
                priority: "normal".to_string(),
                idempotency_key: IdempotencyKey::new(idem).unwrap(),
                request_digest: digest,
                input_json: json!({ "ok": true }),
                requested_caps: caps,
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: Vec::new(),
                now,
            })
            .await
            .unwrap();
        if !auto_steer_topics.is_empty() {
            self.store
                .set_task_auto_steer_topics(tid, &auto_steer_topics)
                .await
                .unwrap();
        }
        self.store
            .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
            .await
            .unwrap();
        self.store
            .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
            .await
            .unwrap();
        tid
    }

    async fn stop(self) {
        self.handle.abort();
        self.up_handle.abort();
    }
}

#[tokio::test]
async fn responses_embeddings_and_swarm_auto_steer_e2e() {
    let srv = TestServer::start(vec![]).await;
    let now = OffsetDateTime::now_utc();
    let aid = AgentId::from_uuid(Uuid::new_v4());
    let mut ceiling = CapabilitySet::new();
    let _ = ceiling.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
        expires_at: now + TimeDuration::days(1),
        revoked: false,
        bound_params: Default::default(),
    });
    srv.store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".to_string(),
            name: "opt-b-agent".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "mock:main".to_string(),
            capability_ceiling: ceiling,
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    let wf1 = WorkflowId::from_uuid(Uuid::new_v4());
    let wf2 = WorkflowId::from_uuid(Uuid::new_v4());
    srv.store
        .ensure_workflow(wf1, &BudgetLimits::default(), now)
        .await
        .unwrap();
    srv.store
        .ensure_workflow(wf2, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let task_a = srv.create_running_task(wf1, aid, "task-a", vec![]).await;
    let task_b = srv
        .create_running_task(
            wf1,
            aid,
            "task-b",
            vec!["workflow.breakthroughs".to_string()],
        )
        .await;
    let task_c = srv.create_running_task(wf1, aid, "task-c", vec![]).await;
    let task_other_wf = srv
        .create_running_task(
            wf2,
            aid,
            "task-other",
            vec!["workflow.breakthroughs".to_string()],
        )
        .await;

    let http = reqwest::Client::new();

    // 1. POST /v1/responses + $0 step replay
    let r1 = http
        .post(format!("{}/v1/responses", srv.base_url))
        .header("x-orbit-task-id", task_a.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "resp-step-1")
        .json(&json!({
            "model": "gpt-4o-mini",
            "instructions": "Be brief.",
            "input": "Summarize ORBIT",
            "max_output_tokens": 128
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let r1_json: serde_json::Value = r1.json().await.unwrap();
    assert_eq!(r1_json["object"], "response");
    assert_eq!(r1_json["output_text"], "Responses OK");
    assert_eq!(*srv.upstream_state.chat_hits.lock().unwrap(), 1);

    let r1_replay = http
        .post(format!("{}/v1/responses", srv.base_url))
        .header("x-orbit-task-id", task_a.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "resp-step-1")
        .json(&json!({
            "model": "gpt-4o-mini",
            "input": "Summarize ORBIT"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1_replay.status(), StatusCode::OK);
    assert_eq!(
        r1_replay
            .headers()
            .get("x-orbit-replayed")
            .unwrap()
            .to_str()
            .unwrap(),
        "true"
    );
    assert_eq!(*srv.upstream_state.chat_hits.lock().unwrap(), 1);

    // 2. POST /v1/embeddings + $0 step replay
    let e1 = http
        .post(format!("{}/v1/embeddings", srv.base_url))
        .header("x-orbit-task-id", task_a.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "emb-step-1")
        .json(&json!({
            "model": "text-embedding-3-small",
            "input": "ORBIT execution kernel"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(e1.status(), StatusCode::OK);
    let e1_json: serde_json::Value = e1.json().await.unwrap();
    assert_eq!(e1_json["object"], "list");
    assert_eq!(*srv.upstream_state.embed_hits.lock().unwrap(), 1);

    let e1_replay = http
        .post(format!("{}/v1/embeddings", srv.base_url))
        .header("x-orbit-task-id", task_a.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "emb-step-1")
        .json(&json!({
            "model": "text-embedding-3-small",
            "input": "ORBIT execution kernel"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(e1_replay.status(), StatusCode::OK);
    assert_eq!(*srv.upstream_state.embed_hits.lock().unwrap(), 1);

    // 3. Swarm Auto-Steer + Monotonic Taint Anti-Laundering + Anti-Spam Cap (max 5)
    let ext_taint = TaintState::Tainted {
        sources: vec!["external_web".to_string()],
    };
    srv.store
        .update_task_taint(task_a, &ext_taint, now)
        .await
        .unwrap();

    for i in 0..8 {
        let pub_resp = http
            .post(format!("{}/v1/topics/publish", srv.base_url))
            .header("x-orbit-task-id", task_a.as_uuid().to_string())
            .header("x-orbit-attempt-epoch", "1")
            .json(&PublishTopicRequest {
                topic: "workflow.breakthroughs".to_string(),
                message_type: "discovery".to_string(),
                schema_version: 1,
                payload: json!({ "idx": i, "finding": "vLLM p95=14.2s" }),
                payload_schema: None,
                max_deliveries: Some(3),
                ttl_seconds: Some(60),
                auto_steer_siblings: true,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(pub_resp.status(), StatusCode::OK);
        let pr: PublishTopicResponse = pub_resp.json().await.unwrap();
        if i < 5 {
            assert_eq!(pr.auto_steered_tasks, 1);
        } else {
            assert_eq!(pr.auto_steered_tasks, 0, "anti-spam cap at 5");
        }
    }

    // Only task_b received 5 directives; task_c & task_other_wf received 0
    let dirs_b = srv.store.list_steering_directives(task_b).await.unwrap();
    assert_eq!(dirs_b.len(), 5);
    assert!(dirs_b[0]
        .message
        .contains("[ORBIT_SWARM_DISCOVERY topic=workflow.breakthroughs"));
    assert!(srv
        .store
        .list_steering_directives(task_c)
        .await
        .unwrap()
        .is_empty());
    assert!(srv
        .store
        .list_steering_directives(task_other_wf)
        .await
        .unwrap()
        .is_empty());

    // Monotonic taint anti-laundering: task_b inherited Tainted from task_a
    let tb_after = srv.store.get_task(task_b).await.unwrap().unwrap();
    assert_eq!(tb_after.taint_state, ext_taint);

    // task_b's next LLM turn automatically injects the swarm discovery in <system-reminder>
    let r_b = http
        .post(format!("{}/v1/responses", srv.base_url))
        .header("x-orbit-task-id", task_b.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .json(&json!({
            "model": "gpt-4o-mini",
            "input": "Continue analysis"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_b.status(), StatusCode::OK);
    let sent = srv
        .upstream_state
        .last_chat_body
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    let sent_str = sent.to_string();
    assert!(sent_str.contains("<system-reminder>"));
    assert!(sent_str.contains("ORBIT_SWARM_DISCOVERY"));

    srv.stop().await;
}
