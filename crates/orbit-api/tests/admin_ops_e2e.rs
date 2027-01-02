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

#[tokio::test]
async fn admin_prerelease_pass1_actor_drain_break_glass_and_f1_f2_controls() {
    let h = setup().await;
    let now = h.clock.now();

    // 1. P0-1: X-Orbit-Admin-Actor attribution persisted in admin_audit_log
    let (st, _) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/status", h.base_url),
        Some(&h.default_admin_key),
        Some("Suspend tenant for billing check"),
        &[("x-orbit-admin-actor", "founder@orbitkernel.dev")],
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Restore tenant_a with malformed header (newline/space rejected via fallback)
    let (st, _) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/status", h.base_url),
        Some(&h.default_admin_key),
        Some("Restore tenant_a"),
        &[("x-orbit-admin-actor", "bad actor with spaces")],
        Some(json!({ "status": "active" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, aud) = send_json(
        Method::GET,
        &format!("{}/v1/admin/audit-log?limit=10", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let entries = aud["entries"].as_array().expect("audit entries");
    assert!(entries
        .iter()
        .any(|e| e["action"] == "tenant.suspend" && e["actor"] == "founder@orbitkernel.dev"));
    assert!(entries.iter().any(|e| e["action"] == "tenant.restore"
        && e["actor"].as_str().unwrap_or("").starts_with("key:")));

    // 2. P0-4: Audited Break-Glass start/end (rejects invalid action / missing tenant)
    let (st, bg_bad) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/break-glass", h.base_url),
        Some(&h.default_admin_key),
        Some("Invalid break glass test"),
        &[("x-orbit-admin-actor", "founder@orbitkernel.dev")],
        Some(json!({ "action": "bogus" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "bg_bad={bg_bad}");

    let (st, bg_missing) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/no_such_tenant/break-glass", h.base_url),
        Some(&h.default_admin_key),
        Some("Missing tenant test"),
        &[],
        Some(json!({ "action": "start" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "bg_missing={bg_missing}");

    let (st, bg_start) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/break-glass", h.base_url),
        Some(&h.default_admin_key),
        Some("Support ticket #101 investigation"),
        &[("x-orbit-admin-actor", "founder@orbitkernel.dev")],
        Some(json!({ "action": "start", "ttl_minutes": 15 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "bg_start={bg_start}");
    assert_eq!(bg_start["action"], "start");
    assert_eq!(bg_start["actor"], "founder@orbitkernel.dev");
    assert!(bg_start["expires_at"].is_string());

    let (st, bg_end) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/break-glass", h.base_url),
        Some(&h.default_admin_key),
        Some("Support ticket #101 closed"),
        &[("x-orbit-admin-actor", "founder@orbitkernel.dev")],
        Some(json!({ "action": "end" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "bg_end={bg_end}");
    assert_eq!(bg_end["action"], "end");

    // 3. Register tenant_a Worker Card -> promote -> schedule + Workspace + quarantined task
    let (st, card) = send_json(
        Method::POST,
        &format!("{}/v1/worker-cards", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        Some(json!({
            "manifest": {
                "schema_version": "orbit.worker_card.v1",
                "slug": "admin-drain-card",
                "display_name": "Admin Drain Card",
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
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "card={card}");
    let card_id = card["card_id"].as_str().expect("card_id").to_string();

    for target in ["assisted", "scheduled"] {
        let (st, promo) = send_json(
            Method::POST,
            &format!("{}/v1/worker-cards/{card_id}/promotions", h.base_url),
            Some(&h.tenant_a_key),
            None,
            &[],
            Some(json!({ "action_risk_class": "reversible_narrow", "target_tier": target })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "promo={promo}");
        let pid = promo["request_id"].as_str().expect("pid");
        let (st, dec) = send_json(
            Method::POST,
            &format!("{}/v1/autonomy/promotions/{pid}/decide", h.base_url),
            Some(&h.tenant_a_key),
            None,
            &[],
            Some(json!({ "approve": true, "note": "approved for test" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "dec={dec}");
    }

    let (st, sched) = send_json(
        Method::POST,
        &format!("{}/v1/schedules", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        Some(json!({
            "card_id": card_id,
            "action_risk_class": "reversible_narrow",
            "interval_seconds": 60,
            "input": { "job": "sync" },
            "audit_probe_bps": 1000
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "sched={sched}");
    let sched_id = sched["schedule_id"].as_str().expect("sched_id").to_string();

    // Register a workspace + task for tenant_a
    let repo_dir = TempDir::new().expect("repo dir");
    std::fs::create_dir_all(repo_dir.path().join("src")).expect("src dir");
    let (st, ws) = send_json(
        Method::POST,
        &format!("{}/v1/workspaces", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        Some(json!({
            "name": "admin-drain-ws",
            "root_path": repo_dir.path().to_string_lossy().to_string(),
            "enforcement_policy": "allow_dev_fallback"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "ws={ws}");
    let ws_id = ws["workspace_id"].as_str().expect("ws_id").to_string();

    let (st, task_resp) = send_json(
        Method::POST,
        &format!("{}/v1/tasks", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": h.agent_id_str,
            "agent_version": "1.0.0",
            "idempotency_key": format!("ws-drain-{}", Uuid::new_v4()),
            "input": {},
            "requested_capabilities": [h.cap_grant],
            "budget_limits": { "cost_nano_usd": 10_000_000 }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "task_resp={task_resp}");
    let task_id_str = task_resp["task_id"].as_str().expect("task_id");
    let task_id = TaskId::from_uuid(Uuid::parse_str(task_id_str).expect("uuid"));
    let running = h
        .store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .expect("dispatch task");
    let epoch = running.attempt_epoch.as_u64();

    // 4. P0-2: Enable Global Drain Mode -> F2 schedule trigger AND F1 workspace commit return 503
    let (st, _) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/kill-switches", h.base_url),
        Some(&h.default_admin_key),
        Some("Incident drain check"),
        &[("x-orbit-admin-actor", "founder@orbitkernel.dev")],
        Some(json!({ "global_drain_mode": true, "drain_reason": "maintenance window" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, dr_sched) = send_json(
        Method::POST,
        &format!("{}/v1/schedules/{sched_id}/trigger", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "dr_sched={dr_sched}");
    assert_eq!(dr_sched["code"], "PLATFORM_DRAIN_MODE");

    let (st, dr_ws) = send_json(
        Method::POST,
        &format!("{}/v1/workspaces/{ws_id}/commit", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[
            ("x-orbit-task-id", task_id_str),
            ("x-orbit-attempt-epoch", &epoch.to_string()),
        ],
        Some(json!({
            "attempt_epoch": epoch,
            "sandbox_enforcement_tier": "unenforced_dev",
            "ops": []
        })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "dr_ws={dr_ws}");
    assert_eq!(dr_ws["code"], "PLATFORM_DRAIN_MODE");

    // Disable Drain Mode -> schedule trigger resumes
    let (st, _) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/kill-switches", h.base_url),
        Some(&h.default_admin_key),
        Some("Drain window completed"),
        &[("x-orbit-admin-actor", "founder@orbitkernel.dev")],
        Some(json!({ "global_drain_mode": false, "clear_drain_reason": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, ok_sched) = send_json(
        Method::POST,
        &format!("{}/v1/schedules/{sched_id}/trigger", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ok_sched={ok_sched}");
    assert_eq!(ok_sched["dispatched"], true);

    // 5. P1-3: Vitals signer/F1/F2 counts, fleet ?status=quarantined, cross-tenant worker-cards & force-quarantine
    // Move task into quarantined directly via state transition so vitals & fleet filter see it
    h.store
        .transition_task(
            task_id,
            TaskTransitionTrigger::Quarantined {
                reason: "tamper simulation".to_string(),
            },
            Some(orbit_core::AttemptEpoch::new(epoch)),
            now,
        )
        .await
        .expect("quarantine task");

    let (st, vitals) = send_json(
        Method::GET,
        &format!("{}/v1/admin/system/vitals", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "vitals={vitals}");
    assert_eq!(vitals["signer_status"], "unconfigured");
    assert_eq!(vitals["scheduled_worker_cards_count"].as_u64(), Some(1));
    assert_eq!(vitals["quarantined_tasks_count"].as_u64(), Some(1));

    let (st, q_tasks) = send_json(
        Method::GET,
        &format!("{}/v1/admin/fleet/tasks?status=quarantined", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "q_tasks={q_tasks}");
    assert_eq!(q_tasks["tasks"].as_array().map(|a| a.len()), Some(1));

    let (st, cards_list) = send_json(
        Method::GET,
        &format!("{}/v1/admin/worker-cards?trust_tier=scheduled", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cards_list={cards_list}");
    assert_eq!(
        cards_list["worker_cards"].as_array().map(|a| a.len()),
        Some(1)
    );
    assert_eq!(cards_list["worker_cards"][0]["tenant_id"], "tenant_a");

    // Cross-tenant admin force-quarantine blocks subsequent schedule trigger
    let (st, q_card) = send_json(
        Method::POST,
        &format!("{}/v1/admin/worker-cards/{card_id}/quarantine", h.base_url),
        Some(&h.default_admin_key),
        Some("Emergency containment"),
        &[("x-orbit-admin-actor", "founder@orbitkernel.dev")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "q_card={q_card}");
    assert_eq!(q_card["card"]["highest_trust_tier"], "quarantined");
    assert!(q_card["quarantined_risk_classes"].as_u64().unwrap_or(0) >= 1);

    let (st, blocked_after_q) = send_json(
        Method::POST,
        &format!("{}/v1/schedules/{sched_id}/trigger", h.base_url),
        Some(&h.tenant_a_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "blocked={blocked_after_q}");
    assert_eq!(
        blocked_after_q["blocked_code"],
        "SCHEDULE_TRUST_TIER_INSUFFICIENT"
    );

    // Confirm SHA-256 audit chain remains intact with all new audited actions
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

#[tokio::test]
async fn admin_godmode_complete_provisioning_members_site_pagination_and_signer() {
    let h = setup().await;
    let now = h.clock.now();

    // 1. Pilot Tenant Provisioning (with starter grant + 1-time orb_ key + owner_email)
    let (st, created) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants", h.base_url),
        Some(&h.default_admin_key),
        Some("Onboard pilot Acme"),
        &[("x-orbit-admin-actor", "founder@orbitkernel.dev")],
        Some(json!({
            "tenant_id": "pilot_acme",
            "display_name": "Acme Pilot",
            "owner_email": "owner@acme.dev",
            "initial_credit_nano_usd": 25_000_000_000i64,
            "max_concurrent_tasks": 12,
            "daily_spend_cap_nano_usd": 50_000_000_000i64,
            "mint_initial_api_key": true,
            "key_label": "acme-init"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "created={created}");
    assert_eq!(created["tenant"]["tenant"]["tenant_id"], "pilot_acme");
    assert_eq!(
        created["initial_balance_nano_usd"].as_i64(),
        Some(25_000_000_000)
    );
    let minted_key = created["initial_api_key"]
        .as_str()
        .expect("1-time initial_api_key")
        .to_string();
    assert!(minted_key.starts_with("orb_"), "key={minted_key}");

    // Duplicate slug -> 409 CONFLICT
    let (st, dup) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants", h.base_url),
        Some(&h.default_admin_key),
        Some("Duplicate slug check"),
        &[],
        Some(json!({
            "tenant_id": "pilot_acme",
            "display_name": "Acme Dup"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "dup={dup}");

    // Audit log MUST NEVER contain the plaintext minted orb_ key
    let (st, aud_page1) = send_json(
        Method::GET,
        &format!("{}/v1/admin/audit-log?limit=1&offset=0", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "aud_page1={aud_page1}");
    assert!(!aud_page1.to_string().contains(&minted_key));
    assert!(aud_page1["total"].as_u64().unwrap_or(0) >= 1);

    // 2. Members directory, invite cancellation, LAST_ADMIN_PROTECTED & force override
    let pilot_tid = orbit_core::TenantId::new("pilot_acme").expect("tid");
    let inv = orbit_core::TenantInviteRecord {
        invite_id: format!("inv_{}", Uuid::new_v4().simple()),
        tenant_id: pilot_tid.clone(),
        email: "invitee@acme.dev".to_string(),
        role: orbit_core::Role::Developer,
        token_sha256: "f".repeat(64),
        status: orbit_core::TenantInviteStatus::Pending,
        invited_by_email: "owner@acme.dev".to_string(),
        expires_at: now + time::Duration::days(7),
        accepted_at: None,
        created_at: now,
    };
    h.store
        .create_tenant_invite(&inv)
        .await
        .expect("create invite");

    let (st, mem_res) = send_json(
        Method::GET,
        &format!(
            "{}/v1/admin/members?tenant_id=pilot_acme&limit=10&offset=0",
            h.base_url
        ),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "mem_res={mem_res}");
    assert_eq!(mem_res["members_total"].as_u64(), Some(1));
    assert_eq!(mem_res["invites_total"].as_u64(), Some(1));
    let member_id = mem_res["members"][0]["member_id"]
        .as_str()
        .expect("member_id")
        .to_string();
    // Never expose invite token hash
    assert!(!mem_res.to_string().contains(&"f".repeat(64)));

    // Demoting sole admin without force -> 409 LAST_ADMIN_PROTECTED
    let (st, protected_res) = send_json(
        Method::PATCH,
        &format!(
            "{}/v1/admin/tenants/pilot_acme/members/{member_id}",
            h.base_url
        ),
        Some(&h.default_admin_key),
        Some("Attempt demote sole admin"),
        &[],
        Some(json!({ "role": "viewer", "force": false })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "protected={protected_res}");
    assert_eq!(protected_res["code"], "LAST_ADMIN_PROTECTED");

    // Demoting sole admin WITH force -> 200 OK
    let (st, forced_res) = send_json(
        Method::PATCH,
        &format!(
            "{}/v1/admin/tenants/pilot_acme/members/{member_id}",
            h.base_url
        ),
        Some(&h.default_admin_key),
        Some("Override sole admin role"),
        &[],
        Some(json!({ "role": "viewer", "force": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "forced={forced_res}");
    assert_eq!(forced_res["role"], "viewer");

    // Cancel pending invite
    let (st, del_inv) = send_json(
        Method::DELETE,
        &format!(
            "{}/v1/admin/tenants/pilot_acme/invites/{}",
            h.base_url, inv.invite_id
        ),
        Some(&h.default_admin_key),
        Some("Revoke unused invite"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "del_inv={del_inv}");

    // Delete member (now viewer, not last admin)
    let (st, del_mem) = send_json(
        Method::DELETE,
        &format!(
            "{}/v1/admin/tenants/pilot_acme/members/{member_id}",
            h.base_url
        ),
        Some(&h.default_admin_key),
        Some("Offboard member"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "del_mem={del_mem}");

    // 3. Expanded platform settings -> public/site-config with max-age=30
    let (st, ps) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/platform-settings", h.base_url),
        Some(&h.default_admin_key),
        Some("Enable incident banner and maintenance notice"),
        &[],
        Some(json!({
            "signup_mode": "waitlist",
            "maintenance_mode": true,
            "maintenance_message": "Upgrading DB nodes",
            "status_override": "maintenance",
            "promo_badge_text": "v1.1 GA",
            "announcement_banner": {
                "enabled": true,
                "level": "incident",
                "message": "Read-only maintenance window"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ps={ps}");
    assert_eq!(ps["maintenance_mode"], true);
    assert_eq!(ps["status_override"], "maintenance");

    let client = reqwest::Client::new();
    let pub_resp = client
        .get(format!("{}/v1/public/site-config", h.base_url))
        .send()
        .await
        .expect("site-config");
    assert_eq!(pub_resp.status(), StatusCode::OK);
    assert_eq!(
        pub_resp
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=30")
    );
    let pub_json: serde_json::Value = pub_resp.json().await.expect("json");
    assert_eq!(pub_json["signup_mode"], "waitlist");
    assert_eq!(pub_json["maintenance_mode"], true);
    assert_eq!(pub_json["maintenance_message"], "Upgrading DB nodes");
    assert_eq!(pub_json["status_override"], "maintenance");
    assert_eq!(pub_json["promo_badge_text"], "v1.1 GA");
    assert_eq!(pub_json["announcement_banner"]["level"], "incident");
    assert!(pub_json["site_updated_at"].is_string());

    // 4. Pagination on /v1/admin/tenants (total >= 3: default, tenant_a, tenant_b, pilot_acme)
    let (st, tp1) = send_json(
        Method::GET,
        &format!("{}/v1/admin/tenants?limit=2&offset=0", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tp1={tp1}");
    let total_tenants = tp1["total"].as_u64().expect("total");
    assert!(total_tenants >= 3, "total_tenants={total_tenants}");
    assert_eq!(tp1["has_more"], true);
    assert_eq!(tp1["tenants"].as_array().map(|a| a.len()), Some(2));

    let (st, tp2) = send_json(
        Method::GET,
        &format!("{}/v1/admin/tenants?limit=2&offset=2", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tp2={tp2}");
    assert!(tp2["tenants"].as_array().map_or(0, |a| a.len()) >= 1);

    // 5. Receipt Signer Keys honest 503 SIGNER_UNCONFIGURED when unattached
    let (st, signer_res) = send_json(
        Method::GET,
        &format!("{}/v1/admin/signer/keys", h.base_url),
        Some(&h.default_admin_key),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "signer={signer_res}");
    assert_eq!(signer_res["code"], "SIGNER_UNCONFIGURED");
}
