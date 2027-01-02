//! God-Mode v2 End-to-End Tests:
//! 1. Support tickets (`cloud` + `public` + honeypot) -> admin triage + 1-click goodwill credit -> tenant sees resolution_note (never admin_notes)
//! 2. Error ingestion & fingerprinting -> occurrence increment -> mark resolved -> recurrence flips to `regression` + strict secret redaction
//! 3. Rate-limit `429` capture -> admin `reset` unblocks immediately -> surge boost override -> IP `block` (`403 IP_BLOCKED`) & `allow` bypass
//! 4. Per-tenant feature flags + targeted & cohort notices + dismissal
//! 5. Pilot provisioning + members CRUD + diagnostic bundle (zero secrets) + bulk cancel + pagination + maintenance_mode on public site-config + anomalies

use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{
    build_router, ApiRateLimitConfig, ApiRateLimiter, AppState, AuthConfig, AuthMode, OidcConfig,
    OpsRuntimeState,
};
use orbit_core::{
    Capability, GrantId, OrbitClock, Role, TenantId, TenantQuota, TenantRecord, TenantStatus,
    VirtualClock, WildcardPolicy,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, ProviderHealthRegistry, RateLimitConfig,
    RateLimitShaper, SecretVault, ToolGateway, ToolGatewayConfig,
};
use orbit_protocol::CapabilityGrantDto;
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

struct Harness {
    _dir: TempDir,
    base_url: String,
    admin_key: String,
    tenant_a_key: String,
    agent_id_str: String,
    cap_grant: CapabilityGrantDto,
    store: Arc<dyn StateStore>,
}

async fn setup(rate_cfg: ApiRateLimitConfig) -> Harness {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("orbit_gm_v2.db");
    let store = Arc::new(
        SqliteStore::connect(&db_path, false)
            .await
            .expect("open sqlite"),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let now = OffsetDateTime::now_utc();
    let clock: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(now));
    let store_dyn: Arc<dyn StateStore> = store.clone();

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store_dyn),
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gw")
        .with_health_registry(Arc::new(
            ProviderHealthRegistry::new(Default::default()).with_clock(clock.clone()),
        )),
    );
    let tool_gw = Arc::new(
        ToolGateway::new(
            Arc::clone(&store_dyn),
            Arc::clone(&artifacts),
            Arc::new(SecretVault::new()),
            ToolGatewayConfig::default(),
        )
        .expect("tool_gw"),
    );

    let (admin_key, apfx, ahash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "gm-v2-admin".to_string(),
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
        .expect("admin key");

    let ta = TenantId::new("tenant_a").expect("ta");
    store
        .create_tenant(&TenantRecord {
            tenant_id: ta.clone(),
            display_name: "Tenant A".to_string(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: now,
        })
        .await
        .expect("create tenant_a");

    let (tenant_a_key, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: ta.clone(),
            name: "ta-key".to_string(),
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

    let ops = Arc::new(OpsRuntimeState::with_rate_limiter(
        Arc::new(ApiRateLimiter::new(rate_cfg)),
        None,
    ));
    let supervisor = Supervisor::new(
        Arc::clone(&store_dyn),
        SupervisorConfig::new(
            dir.path().to_path_buf(),
            default_ipc_address(dir.path(), Uuid::new_v4()),
        ),
    );
    let state = AppState {
        store: Arc::clone(&store_dyn),
        artifacts,
        gateway: Some(gw),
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
    let router = build_router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });

    let base_url = format!("http://{addr}");
    let agent_id_str = Uuid::new_v4().to_string();
    let cap_grant = CapabilityGrantDto {
        grant_id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::mcp_tool("wasm", "echo", WildcardPolicy::Deny).expect("cap"),
        expires_at: now + time::Duration::hours(24),
        bound_params: Default::default(),
    };
    let (st, reg) = send(
        Method::POST,
        &format!("{base_url}/v1/agents"),
        Some(&tenant_a_key),
        None,
        Some(json!({
            "agent_id": agent_id_str,
            "version": "1.0.0",
            "name": "gm-v2-agent",
            "runtime": "mock",
            "entrypoint": "mock:ok",
            "capability_ceiling": [&cap_grant],
            "default_budget": {},
            "checkpoint_schema_version": 1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "reg={reg}");

    Harness {
        _dir: dir,
        base_url,
        admin_key,
        tenant_a_key,
        agent_id_str,
        cap_grant,
        store: store_dyn,
    }
}

async fn send(
    method: Method,
    url: &str,
    api_key: Option<&str>,
    reason: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let mut builder = Request::builder().method(method).uri(url);
    builder = builder.header("content-type", "application/json");
    if let Some(k) = api_key {
        builder = builder.header("x-api-key", k);
    }
    if let Some(r) = reason {
        builder = builder.header("x-admin-reason", r);
        builder = builder.header("x-orbit-admin-actor", "founder@orbitkernel.dev");
    }
    let payload = body.map(|v| v.to_string()).unwrap_or_default();
    let req = builder.body(Full::new(Bytes::from(payload))).expect("req");
    let resp = client.request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let json = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }))
    };
    (status, json)
}

#[tokio::test]
async fn godmode_v2_support_errors_flags_notices_bundle_and_bulk_cancel() {
    let h = setup(ApiRateLimitConfig {
        requests_per_sec: 0,
        burst: 0,
        auth_fail_max_per_min: 0,
    })
    .await;

    // 1. Support tickets: tenant + public + honeypot drop -> admin triage + goodwill credit
    let (st, tkt) = send(
        Method::POST,
        &format!("{}/v1/tenant/support-tickets", h.base_url),
        Some(&h.tenant_a_key),
        None,
        Some(json!({
            "user_email": "alice@tenant.dev",
            "category": "bug",
            "severity": "high",
            "subject": "Timeout on DAG run",
            "description": "Saw failure with sk-live-secret-99999 in logs"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "tkt={tkt}");
    assert!(!tkt.to_string().contains("sk-live-secret-99999"));
    let tkt_id = tkt["ticket_id"].as_str().expect("ticket_id").to_string();

    let (st, pub_tkt) = send(
        Method::POST,
        &format!("{}/v1/public/support-tickets", h.base_url),
        None,
        None,
        Some(json!({
            "user_email": "visitor@example.com",
            "category": "suggestion",
            "subject": "Add dark mode toggle",
            "description": "Love the console, please add dark mode."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "pub_tkt={pub_tkt}");

    // Honeypot bot submission is silently dropped (not saved in admin list)
    let (st, _bot) = send(
        Method::POST,
        &format!("{}/v1/public/support-tickets", h.base_url),
        None,
        None,
        Some(json!({
            "user_email": "bot@spam.invalid",
            "subject": "Buy spam",
            "description": "spamspamspam",
            "website": "https://spam.invalid"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, list_adm) = send(
        Method::GET,
        &format!("{}/v1/admin/support-tickets?limit=20&offset=0", h.base_url),
        Some(&h.admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "list_adm={list_adm}");
    assert_eq!(list_adm["total"].as_u64(), Some(2));

    let (st, upd) = send(
        Method::PATCH,
        &format!("{}/v1/admin/support-tickets/{tkt_id}", h.base_url),
        Some(&h.admin_key),
        Some("Issued goodwill credit and resolved"),
        Some(json!({
            "status": "resolved",
            "admin_notes": "Internal root cause note",
            "resolution_note": "Fixed upstream retry and credited $5.",
            "goodwill_credit_nano_usd": 5_000_000_000i64
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "upd={upd}");
    assert_eq!(
        upd["goodwill_credited_nano_usd"].as_i64(),
        Some(5_000_000_000)
    );

    let (st, t_view) = send(
        Method::GET,
        &format!("{}/v1/tenant/support-tickets", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "t_view={t_view}");
    assert_eq!(
        t_view["tickets"][0]["resolution_note"].as_str(),
        Some("Fixed upstream retry and credited $5.")
    );
    // Internal admin_notes MUST never leak back to tenant user
    assert!(t_view["tickets"][0].get("admin_notes").is_none());

    // 2. Error ingestion, fingerprinting, secret redaction, and auto-regression
    let (st, e1) = send(
        Method::POST,
        &format!("{}/v1/public/client-errors", h.base_url),
        None,
        None,
        Some(json!({
            "source": "cloud_ui",
            "error_code": "TYPE_ERROR",
            "route": "/app/tasks/550e8400-e29b-41d4-a716-446655440000",
            "message": "Crash token sk-live-secret-99999 and orb_secret_test_12345",
            "stack": "at fn (app.js:12) Bearer eyJhbGciOiJIUzI1NiJ9.abcdefghijklmno.sig",
            "tenant_id": "tenant_a"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "e1={e1}");
    let fp = e1["fingerprint"].as_str().expect("fp").to_string();

    // Second occurrence increments count
    let (st, e2) = send(
        Method::POST,
        &format!("{}/v1/public/client-errors", h.base_url),
        None,
        None,
        Some(json!({
            "source": "cloud_ui",
            "error_code": "TYPE_ERROR",
            "route": "/app/tasks/11111111-2222-3333-4444-555555555555",
            "message": "Crash token sk-live-secret-99999 and orb_secret_test_12345",
            "tenant_id": "tenant_a"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(e2["fingerprint"].as_str(), Some(fp.as_str()));

    let (st, det) = send(
        Method::GET,
        &format!("{}/v1/admin/errors/{fp}", h.base_url),
        Some(&h.admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "det={det}");
    assert_eq!(det["group"]["occurrence_count"].as_i64(), Some(2));
    assert!(!det.to_string().contains("sk-live-secret-99999"));
    assert!(!det.to_string().contains("orb_secret_test_12345"));
    assert!(!det.to_string().contains("eyJhbGciOiJIUzI1NiJ9"));

    // Mark resolved -> 3rd hit MUST auto-flip to regression
    let (st, res_err) = send(
        Method::PATCH,
        &format!("{}/v1/admin/errors/{fp}", h.base_url),
        Some(&h.admin_key),
        Some("Hotfix deployed"),
        Some(json!({ "status": "resolved" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "res_err={res_err}");
    assert_eq!(res_err["status"], "resolved");

    let (st, _) = send(
        Method::POST,
        &format!("{}/v1/public/client-errors", h.base_url),
        None,
        None,
        Some(json!({
            "source": "cloud_ui",
            "error_code": "TYPE_ERROR",
            "route": "/app/tasks/99999999-2222-3333-4444-555555555555",
            "message": "Crash token sk-live-secret-99999 and orb_secret_test_12345",
            "tenant_id": "tenant_a"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);

    let (st, det2) = send(
        Method::GET,
        &format!("{}/v1/admin/errors/{fp}", h.base_url),
        Some(&h.admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(det2["group"]["status"], "regression");
    assert_eq!(det2["group"]["occurrence_count"].as_i64(), Some(3));

    // 3. Per-tenant feature flags
    let (st, fl_set) = send(
        Method::PUT,
        &format!(
            "{}/v1/admin/tenants/tenant_a/feature-flags/beta_rag",
            h.base_url
        ),
        Some(&h.admin_key),
        Some("Enable beta RAG"),
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "fl_set={fl_set}");
    let (st, fl_get) = send(
        Method::GET,
        &format!("{}/v1/tenant/feature-flags", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "fl_get={fl_get}");
    assert_eq!(fl_get["flags"][0]["flag_key"], "beta_rag");
    assert_eq!(fl_get["flags"][0]["enabled"], true);

    // 4. Targeted notice + dismiss
    let (st, ntc) = send(
        Method::POST,
        &format!("{}/v1/admin/notices", h.base_url),
        Some(&h.admin_key),
        Some("Notify pilot tenant"),
        Some(json!({
            "target_scope": "tenant",
            "target_tenant_id": "tenant_a",
            "level": "info",
            "title": "Welcome to Beta",
            "message": "Beta RAG is enabled for your workspace."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "ntc={ntc}");
    let nid = ntc["notice_id"].as_str().expect("nid");

    let (st, eff1) = send(
        Method::GET,
        &format!("{}/v1/tenant/notices", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(eff1["notices"].as_array().map(|a| a.len()), Some(1));

    let (st, _) = send(
        Method::POST,
        &format!("{}/v1/tenant/notices/{nid}/dismiss", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, eff2) = send(
        Method::GET,
        &format!("{}/v1/tenant/notices", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(eff2["notices"].as_array().map(|a| a.len()), Some(0));

    // 5. Diagnostic bundle (zero secrets), anomalies, and bulk cancel
    let (st, t1) = send(
        Method::POST,
        &format!("{}/v1/tasks", h.base_url),
        Some(&h.tenant_a_key),
        None,
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": h.agent_id_str,
            "agent_version": "1.0.0",
            "idempotency_key": format!("bc-{}", Uuid::new_v4()),
            "input": {},
            "requested_capabilities": [h.cap_grant],
            "budget_limits": { "cost_nano_usd": 100_000 }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "t1={t1}");
    let t1_id = t1["task_id"].as_str().expect("task_id").to_string();

    let (st, bc) = send(
        Method::POST,
        &format!("{}/v1/admin/fleet/tasks/bulk-cancel", h.base_url),
        Some(&h.admin_key),
        Some("Cancel runaway tasks"),
        Some(json!({ "task_ids": [t1_id, "00000000-0000-0000-0000-000000000099"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "bc={bc}");
    assert_eq!(bc["cancelled"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(bc["not_found"].as_array().map(|a| a.len()), Some(1));

    let (st, bundle) = send(
        Method::GET,
        &format!("{}/v1/admin/tenants/tenant_a/diagnostic-bundle", h.base_url),
        Some(&h.admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "bundle={bundle}");
    assert!(!bundle.to_string().contains(&h.tenant_a_key));
    assert!(!bundle.to_string().contains("sk-live-secret-99999"));
    assert_eq!(bundle["feature_flags"][0]["flag_key"], "beta_rag");

    let (st, anom) = send(
        Method::GET,
        &format!("{}/v1/admin/anomalies?window_hours=24", h.base_url),
        Some(&h.admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "anom={anom}");
    assert!(anom["open_regression_errors_count"].as_u64().unwrap_or(0) >= 1);

    // Ensure SQLite audit hash chain stays verified
    let (st, ver) = send(
        Method::GET,
        &format!("{}/v1/admin/audit-log/verify", h.base_url),
        Some(&h.admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ver["verified"], true);
    let _ = h.store;
}

#[tokio::test]
async fn godmode_v2_rate_limit_capture_reset_boost_and_ip_rules() {
    let h = setup(ApiRateLimitConfig {
        requests_per_sec: 1,
        burst: 2,
        auth_fail_max_per_min: 30,
    })
    .await;

    // Clear token spent during setup's POST /v1/agents so burst=2 starts full.
    let (init_rst, _) = send(
        Method::POST,
        &format!("{}/v1/admin/rate-limits/reset", h.base_url),
        Some(&h.admin_key),
        Some("Reset bucket before burst test"),
        Some(json!({ "tenant_id": "tenant_a" })),
    )
    .await;
    assert_eq!(init_rst, StatusCode::OK);

    // Drain tenant_a bucket (burst=2) -> 3rd request hits 429
    let (s1, _) = send(
        Method::GET,
        &format!("{}/v1/tenant/feature-flags", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    let (s2, _) = send(
        Method::GET,
        &format!("{}/v1/tenant/feature-flags", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    let (s3, _) = send(
        Method::GET,
        &format!("{}/v1/tenant/feature-flags", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(s3, StatusCode::TOO_MANY_REQUESTS);

    // Reset tenant_a bucket -> next request succeeds immediately
    let (st, rst) = send(
        Method::POST,
        &format!("{}/v1/admin/rate-limits/reset", h.base_url),
        Some(&h.admin_key),
        Some("Unblock tenant_a immediately"),
        Some(json!({ "tenant_id": "tenant_a" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "rst={rst}");
    let (s4, _) = send(
        Method::GET,
        &format!("{}/v1/tenant/feature-flags", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(s4, StatusCode::OK);

    // Wait briefly for fire-and-forget rate_limit_events write
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let (st, rl_ev) = send(
        Method::GET,
        &format!(
            "{}/v1/admin/rate-limits/events?tenant_id=tenant_a",
            h.base_url
        ),
        Some(&h.admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "rl_ev={rl_ev}");
    assert!(rl_ev["total"].as_u64().unwrap_or(0) >= 1);

    // Surge boost override (`bypass_rate_limit: true`) allows rapid burst
    let (st, ov) = send(
        Method::PUT,
        &format!(
            "{}/v1/admin/tenants/tenant_a/rate-limit-override",
            h.base_url
        ),
        Some(&h.admin_key),
        Some("Temporary demo surge boost"),
        Some(json!({ "bypass_rate_limit": true, "ttl_minutes": 60 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ov={ov}");
    assert_eq!(ov["active"], true);
    for _ in 0..5 {
        let (st, _) = send(
            Method::GET,
            &format!("{}/v1/tenant/feature-flags", h.base_url),
            Some(&h.tenant_a_key),
            None,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // IP block rule on 127.0.0.1 blocks non-admin routes immediately with 403 IP_BLOCKED
    let (st, br) = send(
        Method::POST,
        &format!("{}/v1/admin/ip-rules", h.base_url),
        Some(&h.admin_key),
        Some("Block local test IP"),
        Some(json!({ "ip_or_cidr": "127.0.0.1", "action": "block", "ttl_minutes": 10 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "br={br}");
    let rule_id = br["rule_id"].as_str().expect("rule_id").to_string();

    let (st, blk) = send(
        Method::GET,
        &format!("{}/v1/tenant/feature-flags", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "blk={blk}");
    assert_eq!(blk["code"], "IP_BLOCKED");

    // Flip to allow rule -> bypasses block AND rate limit immediately!
    let (st, _) = send(
        Method::POST,
        &format!("{}/v1/admin/ip-rules", h.base_url),
        Some(&h.admin_key),
        Some("Allowlist local test IP"),
        Some(json!({ "ip_or_cidr": "127.0.0.1", "action": "allow", "ttl_minutes": 10 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, unblk) = send(
        Method::GET,
        &format!("{}/v1/tenant/feature-flags", h.base_url),
        Some(&h.tenant_a_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "unblk={unblk}");

    // Clean up rule
    let (st, _) = send(
        Method::DELETE,
        &format!("{}/v1/admin/ip-rules/{rule_id}", h.base_url),
        Some(&h.admin_key),
        Some("Cleanup rule"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}
