//! Phase A2 Super-Admin Operational Controls E2E Tests:
//! 1. Strict Global-Admin Isolation
//! 2. Global Drain Mode Enforcement (`503 PLATFORM_DRAIN_MODE`)
//! 3. Global Sandbox Kill Switch (`503 SANDBOX_KILL_SWITCH_ACTIVE`)
//! 4. Tenant Kill-All & Cross-Tenant Isolation + Cross-Tenant Steer/Cancel
//! 5. 24-Provider Circuit Override (`force_open` -> `auto`)
//! 6. Live Pricing / Rate-Card Reload
//! 7. Security Shield, VPS Vitals & Hash-Chained Audit Verification

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    Capability, GrantId, OrbitClock, Role, TaskId, TaskTransitionTrigger, TenantId, TenantQuota,
    TenantRecord, TenantStatus, ToolId, ToolKind, ToolReplayPolicy, ToolSideEffectClass, ToolSpec,
    ToolTrustLevel, VirtualClock, WildcardPolicy,
};
use orbit_gateway::{
    compute_tool_definition_digest, GatewayConfig, LlmGateway, PricingTable,
    ProviderHealthRegistry, RateLimitConfig, RateLimitShaper, SecretVault, ToolGateway,
    ToolGatewayConfig,
};
use orbit_protocol::CapabilityGrantDto;
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

struct OpsHarness {
    _dir: TempDir,
    base_url: String,
    default_admin_key: String,
    tenant_a_key: String,
    tenant_b_key: String,
    agent_id_str: String,
    cap_grant: CapabilityGrantDto,
    store: Arc<dyn StateStore>,
    gateway: Arc<LlmGateway<dyn StateStore>>,
    clock: Arc<VirtualClock>,
}

async fn setup() -> OpsHarness {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("orbit_admin_ops_test.db");
    let store = Arc::new(
        SqliteStore::connect(&db_path, false)
            .await
            .expect("open sqlite"),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let now = OffsetDateTime::now_utc();
    let vclock = Arc::new(VirtualClock::new(now));
    let clock_dyn: Arc<dyn OrbitClock> = vclock.clone();

    let store_dyn: Arc<dyn StateStore> = store.clone();
    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store_dyn),
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gateway")
        .with_health_registry(Arc::new(
            ProviderHealthRegistry::new(Default::default()).with_clock(clock_dyn.clone()),
        )),
    );

    let tool_gw = Arc::new(
        ToolGateway::new(
            Arc::clone(&store_dyn),
            Arc::clone(&artifacts),
            Arc::new(SecretVault::new()),
            ToolGatewayConfig::default(),
        )
        .expect("tool gateway"),
    );

    let (default_admin_key, apfx, ahash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "platform-god-admin".to_string(),
            project_id: None,
            key_prefix: apfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: ahash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .expect("default admin key");

    let ta = TenantId::new("tenant_a").expect("ta");
    let tb = TenantId::new("tenant_b").expect("tb");
    for (tid, name) in [(&ta, "Tenant A"), (&tb, "Tenant B")] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: tid.clone(),
                display_name: name.to_string(),
                status: TenantStatus::Active,
                quota: TenantQuota::default(),
                created_at: now,
            })
            .await
            .expect("create tenant");
    }

    let (tenant_a_key, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: ta.clone(),
            name: "ta-admin".to_string(),
            project_id: None,
            key_prefix: pfx_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Admin, Role::Operator],
            expires_at: None,
            created_at: now,
        })
        .await
        .expect("ta key");

    let (tenant_b_key, pfx_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tb.clone(),
            name: "tb-admin".to_string(),
            project_id: None,
            key_prefix: pfx_b,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_b,
            roles: vec![Role::Admin, Role::Operator],
            expires_at: None,
            created_at: now,
        })
        .await
        .expect("tb key");

    // Register a Wasm tool for sandbox kill-switch testing
    let wasm_digest = artifacts
        .put_bytes(b"\0asm\x01\0\0\0")
        .await
        .expect("put wasm");
    let schema_val = json!({ "type": "object" });
    let def_digest =
        compute_tool_definition_digest("wasm_echo", "echo wasm", &schema_val).expect("digest");
    store
        .register_tool(&ToolSpec {
            tool_id: ToolId::from_uuid(Uuid::new_v4()),
            name: "wasm_echo".to_string(),
            kind: ToolKind::Wasm,
            description: "echo wasm".to_string(),
            input_schema_json: schema_val.to_string(),
            pinned_definition_digest: def_digest,
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: None,
            root_dir: None,
            quarantined: false,
            timeout_ms: 5_000,
            sandbox_policy: Some(orbit_core::SandboxPolicy::default_wasm()),
            wasm_artifact_ref: Some(wasm_digest),
            created_at: now,
        })
        .await
        .expect("register wasm tool");

    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_sandbox_disabled_flag(tool_gw.sandbox_kill_switch_handle()),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store_dyn), sup_cfg);

    let state = AppState {
        store: Arc::clone(&store_dyn),
        artifacts,
        gateway: Some(Arc::clone(&gw)),
        supervisor: supervisor.handle(),
        tool_gateway: Some(tool_gw),
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: Some("test-worker-secret".to_string()),
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(AtomicBool::new(false)),
        ops,
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let router = build_router(state);
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });

    let base_url = format!("http://{addr}");
    let shared_agent_id = Uuid::new_v4().to_string();
    let cap_grant = CapabilityGrantDto {
        grant_id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::mcp_tool("wasm", "wasm_echo", WildcardPolicy::Deny)
            .expect("capability"),
        expires_at: now + time::Duration::hours(24),
        bound_params: Default::default(),
    };
    for key in [&tenant_a_key, &tenant_b_key] {
        let (st, body) = send_json(
            Method::POST,
            &format!("{base_url}/v1/agents"),
            Some(key),
            None,
            &[],
            Some(json!({
                "agent_id": shared_agent_id,
                "version": "1.0.0",
                "name": "ops-test-agent",
                "runtime": "mock",
                "entrypoint": "mock:ok",
                "capability_ceiling": [&cap_grant],
                "default_budget": {},
                "checkpoint_schema_version": 1
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "register agent failed: {body:?}");
    }

    OpsHarness {
        _dir: dir,
        base_url,
        default_admin_key,
        tenant_a_key,
        tenant_b_key,
        agent_id_str: shared_agent_id,
        cap_grant,
        store: store_dyn,
        gateway: gw,
        clock: vclock,
    }
}

async fn send_json(
    method: Method,
    url: &str,
    api_key: Option<&str>,
    reason: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let mut builder = Request::builder()
        .method(method)
        .uri(url)
        .header("content-type", "application/json");
    if let Some(k) = api_key {
        builder = builder.header("x-api-key", k);
    }
    if let Some(r) = reason {
        builder = builder.header("x-admin-reason", r);
    }
    for (hk, hv) in extra_headers {
        builder = builder.header(*hk, *hv);
    }
    let bytes = match body {
        Some(v) => Bytes::from(serde_json::to_vec(&v).expect("json")),
        None => Bytes::new(),
    };
    let req = builder.body(Full::new(bytes)).expect("request");
    let resp = client.request(req).await.expect("response");
    let status = resp.status();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    let parsed: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    (status, parsed)
}

#[tokio::test]
async fn super_admin_phase_a2_operational_controls_e2e() {
    let h = setup().await;

    // 1. Strict Global-Admin Isolation
    for path in [
        "/v1/admin/kill-switches",
        "/v1/admin/fleet/tasks",
        "/v1/admin/providers",
        "/v1/admin/system/vitals",
    ] {
        let (st, _) = send_json(
            Method::GET,
            &format!("{}{}", h.base_url, path),
            Some(&h.tenant_a_key),
            None,
            &[],
            None,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "path {path} must reject non-default admin"
        );
    }
    let (st, _) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_b/kill-all", h.base_url),
        Some(&h.tenant_a_key),
        Some("Attempt cross-tenant kill"),
        &[],
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 2. Global Drain Mode Enforcement
    let (st, ks) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/kill-switches", h.base_url),
        Some(&h.default_admin_key),
        Some("Emergency drain test"),
        &[],
        Some(json!({
            "global_drain_mode": true,
            "drain_reason": "Maintenance window"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ks["global_drain_mode"].as_bool(), Some(true));

    let (st, drain_err) = send_json(
        Method::POST,
        &format!("{}/v1/tasks", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        Some(json!({
            "workflow_id": Uuid::new_v4().to_string(),
            "agent_id": h.agent_id_str,
            "agent_version": "1.0.0",
            "input": { "hello": "world" },
            "idempotency_key": "drain-test-1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(drain_err["code"].as_str(), Some("PLATFORM_DRAIN_MODE"));

    let (st, _) = send_json(
        Method::GET,
        &format!("{}/v1/health", h.base_url),
        None,
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Disable drain mode -> POST /v1/tasks succeeds
    let (st, _) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/kill-switches", h.base_url),
        Some(&h.default_admin_key),
        Some("End drain window"),
        &[],
        Some(json!({ "global_drain_mode": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, task_a) = send_json(
        Method::POST,
        &format!("{}/v1/tasks", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        Some(json!({
            "workflow_id": Uuid::new_v4().to_string(),
            "agent_id": h.agent_id_str,
            "agent_version": "1.0.0",
            "input": { "tenant": "a" },
            "idempotency_key": "task-a-1",
            "requested_capabilities": [&h.cap_grant]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let task_a_id = task_a["task_id"].as_str().expect("task_a_id").to_string();
    let task_a_uuid = Uuid::parse_str(&task_a_id).expect("uuid");
    let running_a = h
        .store
        .transition_task(
            TaskId::from_uuid(task_a_uuid),
            TaskTransitionTrigger::Dispatched,
            None,
            h.clock.now(),
        )
        .await
        .expect("dispatch task_a");
    let epoch_a = running_a.attempt_epoch.as_u64().to_string();

    // 3. Global Sandbox Kill Switch
    let (st, ks) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/kill-switches", h.base_url),
        Some(&h.default_admin_key),
        Some("Disable Wasm sandbox globally"),
        &[],
        Some(json!({
            "sandbox_execution_disabled": true,
            "sandbox_disable_reason": "CVE mitigation"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ks["sandbox_execution_disabled"].as_bool(), Some(true));

    let (st, sbx_err) = send_json(
        Method::POST,
        &format!("{}/v1/tools/invoke", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[
            ("x-orbit-task-id", &task_a_id),
            ("x-orbit-attempt-epoch", &epoch_a),
        ],
        Some(json!({
            "tool_name": "wasm_echo",
            "arguments": {},
            "idempotency_key": "sbx-1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(sbx_err["code"].as_str(), Some("SANDBOX_KILL_SWITCH_ACTIVE"));

    // 4. Tenant Kill-All & Cross-Tenant Isolation + Cross-Tenant Steer/Cancel
    let (st, task_b) = send_json(
        Method::POST,
        &format!("{}/v1/tasks", h.base_url),
        Some(&h.tenant_b_key),
        None,
        &[],
        Some(json!({
            "workflow_id": Uuid::new_v4().to_string(),
            "agent_id": h.agent_id_str,
            "agent_version": "1.0.0",
            "input": { "tenant": "b" },
            "idempotency_key": "task-b-1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let task_b_id = task_b["task_id"].as_str().expect("task_b_id").to_string();

    let (st, fleet) = send_json(
        Method::GET,
        &format!("{}/v1/admin/fleet/tasks?limit=50", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(fleet["tasks"].as_array().map_or(0, |a| a.len()) >= 2);

    // Cross-tenant steer on tenant_b's task
    let (st, steer_resp) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tasks/{}/steer", h.base_url, task_b_id),
        Some(&h.default_admin_key),
        Some("Admin steering check"),
        &[],
        Some(json!({ "message": "Use concise output", "persistent": false })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(steer_resp["source"].as_str(), Some("admin"));

    // Kill all active tasks for tenant_a ONLY
    let (st, kill_res) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/kill-all", h.base_url),
        Some(&h.default_admin_key),
        Some("Contain runaway tenant_a loop"),
        &[],
        Some(json!({ "suspend_tenant": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(kill_res["cancelled_tasks"].as_u64(), Some(1));

    // Verify tenant_b's task is still queued (untouched), then cancel it via admin task cancel
    let (st, tb_task) = send_json(
        Method::GET,
        &format!("{}/v1/tasks/{}", h.base_url, task_b_id),
        Some(&h.tenant_b_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tb_task["state"].as_str(), Some("queued"));

    let (st, cancel_b) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tasks/{}/cancel", h.base_url, task_b_id),
        Some(&h.default_admin_key),
        Some("Clean up task_b"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cancel_b["status"].as_str(), Some("CANCELLED"));

    // 5. 24-Provider Circuit Override (`force_open` -> `auto`)
    let (st, _) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/providers/openai/circuit", h.base_url),
        Some(&h.default_admin_key),
        Some("OpenAI upstream outage"),
        &[],
        Some(json!({ "mode": "force_open", "reason": "502 storm" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, provs) = send_json(
        Method::GET,
        &format!("{}/v1/admin/providers", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let openai_row = provs["providers"]
        .as_array()
        .expect("providers")
        .iter()
        .find(|p| p["provider_id"].as_str() == Some("openai"))
        .expect("openai row");
    assert_eq!(
        openai_row["manual_override_mode"].as_str(),
        Some("force_open")
    );
    assert!(h
        .gateway
        .health_registry()
        .try_acquire("openai", h.clock.now())
        .is_err());

    let (st, _) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/providers/openai/circuit", h.base_url),
        Some(&h.default_admin_key),
        Some("OpenAI recovered"),
        &[],
        Some(json!({ "mode": "auto" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(h
        .gateway
        .health_registry()
        .try_acquire("openai", h.clock.now())
        .is_ok());

    // 6. Live Pricing / Rate-Card Reload
    let (st, pricing_resp) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/pricing", h.base_url),
        Some(&h.default_admin_key),
        Some("Adjust gateway call fee & gpt-4o-mini rate"),
        &[],
        Some(json!({
            "credit_schedule": { "gateway_call_nano_usd": 750000 },
            "model_pricing_overrides": [{
                "provider_id": "openai",
                "model_id": "gpt-4o-mini",
                "input_nano_usd_per_token": 200,
                "output_nano_usd_per_token": 800
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        pricing_resp["credit_schedule"]["gateway_call_nano_usd"].as_i64(),
        Some(750_000)
    );
    let live_rate = h.gateway.pricing_snapshot().rate_for("gpt-4o-mini");
    assert_eq!(live_rate.input_nano_usd_per_1m, 200_000_000);
    assert_eq!(live_rate.output_nano_usd_per_1m, 800_000_000);

    // 7. Security Shield, VPS Vitals & Hash-Chained Audit Verification
    let (st, _) = send_json(
        Method::GET,
        &format!("{}/v1/tasks", h.base_url),
        Some("orb_invalid_key_0000"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, shield) = send_json(
        Method::GET,
        &format!("{}/v1/admin/security/shield", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(shield["events"].as_array().map_or(0, |a| a.len()) >= 1);

    let (st, vitals) = send_json(
        Method::GET,
        &format!("{}/v1/admin/system/vitals", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(vitals["memory_total_bytes"].as_u64().unwrap_or(0) > 0);
    assert!(vitals["cpu_cores"].as_u64().unwrap_or(0) > 0);
    assert!(!vitals["os_name"].as_str().unwrap_or("").is_empty());
    assert!(matches!(
        vitals["oracle_watchdog_status"].as_str(),
        Some("healthy" | "at_risk_idle" | "resource_pressure")
    ));

    let (st, verify) = send_json(
        Method::GET,
        &format!("{}/v1/admin/audit-log/verify", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(verify["verified"].as_bool(), Some(true));
}
