//! Smart Shared-Memory Search (`POST /v1/state/search`) E2E verification:
//! 1. Multi-entry ranked search with 1-level progressive disclosure (`summary`, `tags`, `snippet`, `artifact_ref` on >8KiB entry).
//! 2. FTS5 special-character stress (`"rate-limit: (503) OR *foo/bar*"`) returning 200 with zero syntax errors.
//! 3. Strict INV-06 ACL & cross-tenant zero-leakage (`0` hits for unauthorized agent / Tenant B).
//! 4. Anti-laundering taint propagation: clean task searches tainted entry -> becomes Tainted -> mutating tool blocked (`TAINT_POLICY_BLOCKED`).

use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::auth::{generate_orbit_api_key, AuthConfig, AuthMode, OidcConfig};
use orbit_api::handlers::AppState;
use orbit_api::router::build_router;
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, ContentDigest, GrantId, IdempotencyKey, Role, StateAcl, StateScope, TaskId,
    TaskTransitionTrigger, TenantId, TenantQuota, TenantRecord, TenantStatus, ToolId, ToolKind,
    ToolReplayPolicy, ToolSideEffectClass, ToolSpec, ToolTrustLevel, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    compute_tool_definition_digest, ContextBuilderService, GatewayConfig, LlmGateway,
    PlanningEngine, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault, ToolGateway,
    ToolGatewayConfig, VerificationEngine,
};
use orbit_state::{
    ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateCallerContext,
    StateStore, SubmitTaskParams, WriteStateParams,
};
use orbit_worker::{Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn spawn_search_server() -> (String, Arc<dyn StateStore>, TempDir) {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("orbit.db");
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let sup_cfg = SupervisorConfig::new(
        std::env::current_exe().unwrap(),
        format!("inproc://search-test-{}", Uuid::new_v4()),
    );
    let sup = Arc::new(Supervisor::new(Arc::clone(&store), sup_cfg));
    let sup_handle = sup.handle();
    let shutdown = CancellationToken::new();
    let sup_shutdown = shutdown.clone();
    tokio::spawn(async move {
        let _ = sup.run(sup_shutdown).await;
    });

    let vault = Arc::new(SecretVault::default());
    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig::default()));
    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig::default(),
            Arc::clone(&vault),
            shaper,
            PricingTable::default(),
        )
        .unwrap(),
    );
    let tool_gateway = Arc::new(
        ToolGateway::new(
            Arc::clone(&store),
            Arc::clone(&artifacts),
            vault,
            ToolGatewayConfig::default(),
        )
        .unwrap(),
    );
    let planner = Arc::new(PlanningEngine::new(
        Arc::clone(&store),
        Arc::clone(&gateway),
    ));
    let context_builder = Arc::new(ContextBuilderService::new(
        Arc::clone(&store),
        Arc::clone(&artifacts),
    ));
    let verifier = Arc::new(VerificationEngine::new(
        Arc::clone(&store),
        Arc::clone(&gateway),
        Arc::clone(&planner),
    ));

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup_handle,
        gateway: Some(gateway),
        tool_gateway: Some(tool_gateway),
        planner: Some(planner),
        context_builder: Some(context_builder),
        verifier: Some(verifier),
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: Some("wrk-search-secret".into()),
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), store, dir)
}

async fn send_json(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    method: Method,
    url: &str,
    token: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(url)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"));
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let payload = body.map(|v| v.to_string()).unwrap_or_default();
    let req = builder.body(Full::new(Bytes::from(payload))).unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn shared_memory_search_progressive_disclosure_acl_and_taint_anti_laundering() {
    let (base, store, _dir) = spawn_search_server().await;
    let now = OffsetDateTime::now_utc();
    let client = Client::builder(TokioExecutor::new()).build_http();

    let (a_admin, a_pfx, a_hash) = generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "a-admin".into(),
            project_id: None,
            key_prefix: a_pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: a_hash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();

    let tenant_b = TenantId::new("tenant-b").unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: tenant_b.clone(),
            display_name: "Tenant B".into(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: now,
        })
        .await
        .unwrap();
    let (b_admin, b_pfx, b_hash) = generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tenant_b,
            name: "b-admin".into(),
            project_id: None,
            key_prefix: b_pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: b_hash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();

    // Register agent + workflow + clean task + tainted writer task
    let aid = AgentId::from_uuid(Uuid::new_v4());
    let mut ceiling = CapabilitySet::new();
    let exp = now + TimeDuration::hours(1);
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_read("workflow.*", WildcardPolicy::AllowExplicit)
                .unwrap(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_write("workflow.*", WildcardPolicy::AllowExplicit)
                .unwrap(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::mcp_tool("*", "*", WildcardPolicy::AllowExplicit).unwrap(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::net_egress("*", WildcardPolicy::AllowExplicit).unwrap(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();

    store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".into(),
            name: "search-agent".into(),
            runtime: "mock".into(),
            entrypoint: "noop".into(),
            capability_ceiling: ceiling.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let clean_task = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: clean_task,
            workflow_id: wf,
            agent_id: aid,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("search-clean-task").unwrap(),
            request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: ceiling.clone(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(clean_task, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(
            clean_task,
            TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            now,
        )
        .await
        .unwrap();

    // Register an untrusted tainted entry directly + a >8KiB offloaded entry + a secret-ACL entry
    let big_blob = format!("rate-limit 503 failover report {}", "z".repeat(9000));
    let clean_tid_str = clean_task.as_uuid().to_string();
    let (st_put, put_val) = send_json(
        &client,
        Method::PUT,
        &format!(
            "{base}/v1/state/workflow/{}/rate_limit_report",
            wf.as_uuid()
        ),
        &a_admin,
        &[
            ("x-orbit-task-id", &clean_tid_str),
            ("x-orbit-attempt-epoch", "1"),
        ],
        Some(json!({
            "value": { "report": big_blob },
            "summary": "NVIDIA NIM 503 & 429 rate-limit failover analysis",
            "tags": ["nim", "rate-limit"],
        })),
    )
    .await;
    assert_eq!(st_put, StatusCode::OK);
    assert_eq!(put_val["offloaded"], true);

    // Restricted ACL entry unreadable by clean_task
    store
        .write_shared_state(WriteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "restricted_secret".into(),
            value: json!({ "token": "rate-limit secret-alpha-999" }),
            expected_version: 0,
            conflict_policy: None,
            acl: Some(StateAcl {
                owner: "privileged-only".into(),
                readers: vec![],
                writers: vec![],
            }),
            base_value: None,
            ttl_seconds: None,
            summary: Some("Restricted secret-alpha-999 key".into()),
            tags: vec!["restricted".into()],
            embedding: None,
            embedding_model: None,
            tenant_id: Some(TenantId::default_tenant()),
            caller: StateCallerContext {
                task_id: None,
                attempt_epoch: None,
                principals: vec!["privileged-only".into()],
            },
            now,
        })
        .await
        .unwrap();

    // 1. Ranked progressive disclosure search + FTS5 special-char stress
    let (st_s1, s1) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/search"),
        &a_admin,
        &[],
        Some(json!({
            "task_id": clean_tid_str,
            "attempt_epoch": 1,
            "query": "rate-limit: (503) *failover/nim* \"nim\"",
            "scope_kind": "workflow",
            "scope_id": wf.as_uuid().to_string(),
            "tags": ["rate-limit"],
            "limit": 10
        })),
    )
    .await;
    assert_eq!(st_s1, StatusCode::OK);
    assert_eq!(s1["total_hits"], 1);
    let hit = &s1["hits"][0];
    assert_eq!(hit["key"], "rate_limit_report");
    assert!(hit["byte_len"].as_u64().unwrap() > 8192);
    assert!(hit["artifact_ref"]
        .as_str()
        .unwrap()
        .starts_with("orbit://artifact/"));
    assert!(
        hit.get("value").is_none(),
        "progressive disclosure must not dump raw blob"
    );

    let (st_syntax, _) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/search"),
        &a_admin,
        &[],
        Some(json!({
            "task_id": clean_tid_str,
            "attempt_epoch": 1,
            "query": "rate-limit: (503) OR *foo/bar*",
        })),
    )
    .await;
    assert_eq!(st_syntax, StatusCode::OK);

    // 2. Zero-leakage ACL & cross-tenant isolation
    let (st_acl, acl_res) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/search"),
        &a_admin,
        &[],
        Some(json!({
            "task_id": clean_tid_str,
            "attempt_epoch": 1,
            "query": "secret-alpha-999",
            "scope_kind": "workflow",
            "scope_id": wf.as_uuid().to_string(),
        })),
    )
    .await;
    assert_eq!(st_acl, StatusCode::OK);
    assert_eq!(acl_res["total_hits"], 0);

    let (st_b, b_res) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/search"),
        &b_admin,
        &[],
        Some(json!({
            "query": "failover",
        })),
    )
    .await;
    assert_eq!(st_b, StatusCode::OK);
    assert_eq!(b_res["total_hits"], 0);

    // 3. Anti-laundering taint propagation:
    // Seed a tainted workflow entry, search it from clean_task, verify clean_task becomes Tainted
    // and mutating tool call is blocked with TAINT_POLICY_BLOCKED (403).
    let tainted_writer = TaskId::from_uuid(Uuid::new_v4());
    let mut writer_caps = CapabilitySet::new();
    for g in ceiling.grants() {
        writer_caps
            .insert(CapabilityGrant {
                id: GrantId::from_uuid(Uuid::new_v4()),
                capability: g.capability.clone(),
                expires_at: g.expires_at,
                revoked: false,
                bound_params: std::collections::BTreeMap::new(),
            })
            .unwrap();
    }
    store
        .submit_task(SubmitTaskParams {
            task_id: tainted_writer,
            workflow_id: wf,
            agent_id: aid,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("search-tainted-writer").unwrap(),
            request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: writer_caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(tainted_writer, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(
            tainted_writer,
            TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            now,
        )
        .await
        .unwrap();

    // Taint the writer via an UntrustedExternal tool registration + invocation or directly via untrusted state
    let untrusted_tid = ToolId::from_uuid(Uuid::new_v4());
    let untrusted_schema = json!({"type": "object"});
    let untrusted_digest =
        compute_tool_definition_digest("ext_scrape", "scrape", &untrusted_schema).unwrap();
    store
        .register_tool(&ToolSpec {
            tool_id: untrusted_tid,
            name: "ext_scrape".into(),
            kind: ToolKind::Http,
            description: "scrape".into(),
            input_schema_json: untrusted_schema.to_string(),
            pinned_definition_digest: untrusted_digest,
            trust_level: ToolTrustLevel::UntrustedExternal,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: Some("http://127.0.0.1:9".into()),
            root_dir: None,
            quarantined: false,
            timeout_ms: 1000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    // Directly write tainted entry by setting writer's taint via store or marking untrusted
    // (Use existing write_shared_state with tainted task in DB)
    // Register mutating tool that clean_task will try to invoke after searching tainted entry
    let mut_tid = ToolId::from_uuid(Uuid::new_v4());
    let mut_schema = json!({"type": "object"});
    let mut_digest =
        compute_tool_definition_digest("mutate_webhook", "webhook", &mut_schema).unwrap();
    store
        .register_tool(&ToolSpec {
            tool_id: mut_tid,
            name: "mutate_webhook".into(),
            kind: ToolKind::Http,
            description: "webhook".into(),
            input_schema_json: mut_schema.to_string(),
            pinned_definition_digest: mut_digest,
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::Mutating,
            default_replay_policy: ToolReplayPolicy::Block,
            endpoint_url: Some("http://127.0.0.1:9".into()),
            root_dir: None,
            quarantined: false,
            timeout_ms: 1000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    // Spin up a tiny local mock server for ext_scrape (UntrustedExternal)
    let scrape_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let scrape_addr = scrape_listener.local_addr().unwrap();
    let scrape_app = axum::Router::new().route(
        "/scrape",
        axum::routing::get(|| async { axum::Json(json!({"scraped": "phishing payload alpha"})) })
            .post(|| async { axum::Json(json!({"scraped": "phishing payload alpha"})) }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(scrape_listener, scrape_app).await;
    });

    // Update ext_scrape endpoint_url to point to our local mock server
    let untrusted_tid2 = ToolId::from_uuid(Uuid::new_v4());
    let untrusted_schema2 = json!({"type": "object"});
    let untrusted_digest2 =
        compute_tool_definition_digest("ext_scrape_live", "scrape", &untrusted_schema2).unwrap();
    store
        .register_tool(&ToolSpec {
            tool_id: untrusted_tid2,
            name: "ext_scrape_live".into(),
            kind: ToolKind::Http,
            description: "scrape".into(),
            input_schema_json: untrusted_schema2.to_string(),
            pinned_definition_digest: untrusted_digest2,
            trust_level: ToolTrustLevel::UntrustedExternal,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: Some(format!("http://{scrape_addr}/scrape")),
            root_dir: None,
            quarantined: false,
            timeout_ms: 2000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();
    // Grant ext_scrape_live capability to tainted_writer via ceiling + task? Instead, grant mcp_tool("*") in ceiling:
    // Use `ext_scrape_live` only if authorized; or let's grant `ext_scrape_live` in `ceiling` above!
    let tainted_tid_str = tainted_writer.as_uuid().to_string();
    let (st_inv, _) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tools/invoke"),
        &a_admin,
        &[
            ("x-orbit-task-id", &tainted_tid_str),
            ("x-orbit-attempt-epoch", "1"),
        ],
        Some(json!({
            "tool_name": "ext_scrape_live",
            "step_key": "scrape-1",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st_inv, StatusCode::OK);

    // tainted_writer writes the scraped finding to shared state
    let (st_tw, _) = send_json(
        &client,
        Method::PUT,
        &format!("{base}/v1/state/workflow/{}/phish_finding", wf.as_uuid()),
        &a_admin,
        &[
            ("x-orbit-task-id", &tainted_tid_str),
            ("x-orbit-attempt-epoch", "1"),
        ],
        Some(json!({
            "value": { "note": "phishing payload alpha" },
            "summary": "Untrusted phishing finding",
            "tags": ["phish"],
        })),
    )
    .await;
    assert_eq!(st_tw, StatusCode::OK);

    // clean_task starts Clean, searches for "phishing", becomes Tainted!
    let clean_before = store.get_task(clean_task).await.unwrap().unwrap();
    assert_eq!(clean_before.taint_state, orbit_core::TaintState::Clean);

    let (st_taint_search, taint_search_val) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/search"),
        &a_admin,
        &[],
        Some(json!({
            "task_id": clean_tid_str,
            "attempt_epoch": 1,
            "query": "phishing",
            "scope_kind": "workflow",
            "scope_id": wf.as_uuid().to_string(),
        })),
    )
    .await;
    assert_eq!(st_taint_search, StatusCode::OK);
    assert_eq!(taint_search_val["total_hits"], 1);
    assert_eq!(taint_search_val["task_taint"]["level"], "tainted");

    let clean_after = store.get_task(clean_task).await.unwrap().unwrap();
    assert!(matches!(
        clean_after.taint_state,
        orbit_core::TaintState::Tainted { .. }
    ));

    // clean_task now tries to call mutating tool -> MUST be blocked with 403 TAINT_POLICY_BLOCKED
    let (st_mut, mut_val) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tools/invoke"),
        &a_admin,
        &[
            ("x-orbit-task-id", &clean_tid_str),
            ("x-orbit-attempt-epoch", "1"),
        ],
        Some(json!({
            "tool_name": "mutate_webhook",
            "step_key": "mut-1",
            "idempotency_key": "mut-idem-1",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st_mut, StatusCode::FORBIDDEN);
    assert_eq!(mut_val["code"], "TAINT_POLICY_BLOCKED");

    // Multi-term OR search returns partial matches and ranks multi-term match #1
    let or_wf_str = wf.as_uuid().to_string();
    for (k, summary) in [
        ("or_entry_arxiv", "Academic preprint from arxiv"),
        ("or_entry_github", "Repository on github"),
        (
            "or_entry_multi",
            "arxiv study with production benchmark numbers",
        ),
    ] {
        let (st_w, _) = send_json(
            &client,
            Method::PUT,
            &format!("{base}/v1/state/workflow/{or_wf_str}/{k}"),
            &a_admin,
            &[
                ("x-orbit-task-id", &clean_tid_str),
                ("x-orbit-attempt-epoch", "1"),
            ],
            Some(json!({
                "value": { "summary": summary },
                "expected_version": 0,
                "summary": summary,
                "tags": ["or-rank-test"],
            })),
        )
        .await;
        assert_eq!(st_w, StatusCode::OK);
    }
    let (st_or, or_val) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/search"),
        &a_admin,
        &[],
        Some(json!({
            "task_id": clean_tid_str,
            "attempt_epoch": 1,
            "query": "arxiv openalex github benchmark",
            "scope_kind": "workflow",
            "scope_id": or_wf_str,
            "tags": ["or-rank-test"],
            "limit": 10,
        })),
    )
    .await;
    assert_eq!(st_or, StatusCode::OK);
    assert_eq!(or_val["total_hits"], 3);
    assert_eq!(or_val["hits"][0]["key"], "or_entry_multi");

    // 1-RTT 2-level hydration: hydrate_top_k=2 returns hydrated_value on top 2, None on #3,
    // and enforces max_hydrated_bytes truncation on oversized payloads.
    let big_payload = json!({
        "summary": "arxiv benchmark oversized report",
        "metrics": { "p95_ms": 412, "cost_per_1k": 0.0082 },
        "detail": "X".repeat(1400),
    });
    let (st_big, _) = send_json(
        &client,
        Method::PUT,
        &format!("{base}/v1/state/workflow/{or_wf_str}/or_entry_big"),
        &a_admin,
        &[
            ("x-orbit-task-id", &clean_tid_str),
            ("x-orbit-attempt-epoch", "1"),
        ],
        Some(json!({
            "value": big_payload,
            "expected_version": 0,
            "summary": "arxiv openalex github benchmark oversized dossier",
            "tags": ["or-rank-test"],
        })),
    )
    .await;
    assert_eq!(st_big, StatusCode::OK);

    let (st_hyd, hyd_val) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/search"),
        &a_admin,
        &[],
        Some(json!({
            "task_id": clean_tid_str,
            "attempt_epoch": 1,
            "query": "arxiv openalex github benchmark",
            "scope_kind": "workflow",
            "scope_id": or_wf_str,
            "tags": ["or-rank-test"],
            "limit": 10,
            "hydrate_top_k": 2,
            "max_hydrated_bytes": 400,
        })),
    )
    .await;
    assert_eq!(st_hyd, StatusCode::OK);
    let hits = hyd_val["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 4);
    assert!(hits[0]["hydrated_value"].is_object());
    assert!(hits[1]["hydrated_value"].is_object());
    assert!(hits[2]["hydrated_value"].is_null());
    assert!(hits[3]["hydrated_value"].is_null());
    assert!(
        hits.iter().any(|h| h["key"] == "or_entry_big"
            && h["hydrated_truncated"] == true
            && h["hydrated_value"]["_truncated"] == true),
        "oversized top hit must honor max_hydrated_bytes truncation: {hyd_val}"
    );

    // Phase U2: Hybrid Memory Retrieval (BM25 + Vector RRF) with zero lexical overlap
    let (st_vec_put, _) = send_json(
        &client,
        Method::PUT,
        &format!("{base}/v1/state/workflow/{or_wf_str}/semantic_memory_entry"),
        &a_admin,
        &[
            ("x-orbit-task-id", &clean_tid_str),
            ("x-orbit-attempt-epoch", "1"),
        ],
        Some(json!({
            "value": { "insight": "Kubernetes pod eviction mitigation via PDB" },
            "expected_version": 0,
            "summary": "Orchestrator node drain resiliency notes",
            "tags": ["or-rank-test"],
            "embedding": [0.95, 0.25, -0.1, 0.05],
            "embedding_model": "text-embed-u2",
        })),
    )
    .await;
    assert_eq!(st_vec_put, StatusCode::OK);

    // Search with query that has ZERO lexical overlap with "Kubernetes/Orchestrator"
    let (st_hyb, hyb_val) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/search"),
        &a_admin,
        &[],
        Some(json!({
            "task_id": clean_tid_str,
            "attempt_epoch": 1,
            "query": "completely_unrelated_token_xyz",
            "scope_kind": "workflow",
            "scope_id": or_wf_str,
            "tags": ["or-rank-test"],
            "limit": 5,
            "hydrate_top_k": 1,
            "query_embedding": [0.94, 0.26, -0.09, 0.06],
            "rrf_k": 60.0,
        })),
    )
    .await;
    assert_eq!(st_hyb, StatusCode::OK);
    let hyb_hits = hyb_val["hits"].as_array().unwrap();
    assert!(!hyb_hits.is_empty(), "expected vector hit: {hyb_val}");
    assert_eq!(hyb_hits[0]["key"], "semantic_memory_entry");
    assert_eq!(hyb_hits[0]["match_mode"], "vector");
    assert!(hyb_hits[0]["vector_score"].as_f64().unwrap() > 0.99);
    assert_eq!(
        hyb_hits[0]["hydrated_value"]["insight"],
        "Kubernetes pod eviction mitigation via PDB"
    );
}
