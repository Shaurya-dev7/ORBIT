//! End-to-end runtime license expiry and anti-clock-rollback enforcement tests.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    sign_license_claims_with_seed, AgentId, AgentSpec, AgentStatus, BudgetLimits, CapabilitySet,
    LicenseClaims, LicenseStatus, LicenseTier, OrbitClock, VirtualClock,
};
use orbit_state::{ArtifactStore, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::{Duration, OffsetDateTime};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn send_json(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    method: Method,
    url: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(url);
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(v.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder.body(req_body).expect("build request");
    let res = client.request(req).await.expect("send request");
    let status = res.status();
    let bytes = res
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, val)
}

#[tokio::test]
async fn runtime_license_enforces_expiry_and_clock_rollback_without_restart() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("orbit.db");
    let store = Arc::new(SqliteStore::connect(&db_path, false).await.expect("sqlite"));
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let t0 = OffsetDateTime::now_utc();
    let vclock = Arc::new(VirtualClock::new(t0));
    let clock_dyn: Arc<dyn OrbitClock> = vclock.clone();

    let seed = [88u8; 32];
    let claims = LicenseClaims {
        license_id: "lic_pilot_14d".to_string(),
        tier: LicenseTier::Startup,
        subject: "Pilot Customer Corp".to_string(),
        kid: "k1".to_string(),
        issued_at: t0,
        not_before: Some(t0),
        expires_at: Some(t0 + Duration::days(14)),
        grace_hours: 0,
        max_orbit_version: None,
        deployment_binding: None,
        max_tenants: Some(5),
        max_concurrent_tasks: Some(10),
        features: vec!["analytics".to_string()],
    };
    let (token, pk) = sign_license_claims_with_seed(&claims, &seed).expect("sign");

    let ops = Arc::new(OpsRuntimeState::from_env(AuthMode::Local).with_clock(clock_dyn.clone()));
    ops.configure_license(
        Some(token),
        vec![("k1".to_string(), pk)],
        None,
        LicenseStatus::community(),
    );
    let initial = ops
        .verify_and_enforce_license(store.as_ref())
        .await
        .expect("initial license valid");
    assert_eq!(initial.tier, LicenseTier::Startup);

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".to_string(),
            name: "Pilot Agent".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "mock".to_string(),
            capability_ceiling: CapabilitySet::new(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: t0,
        })
        .await
        .expect("register agent");

    let store_dyn: Arc<dyn StateStore> = store.clone();
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store_dyn), sup_cfg);

    let app = build_router(AppState {
        store: store_dyn,
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::Local,
            oidc: OidcConfig::default(),
            worker_secret: None,
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(AtomicBool::new(false)),
        ops,
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });

    let client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>> =
        Client::builder(TokioExecutor::new()).build_http();
    let base = format!("http://{addr}");

    // 1. Day 1: POST /v1/tasks succeeds (201) and advances DB clock watermark
    vclock.advance(Duration::hours(4));
    let (st1, body1) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": agent_id.to_string(),
            "agent_version": "1.0.0",
            "input": { "prompt": "day 1 task" },
            "idempotency_key": format!("idem-{}", Uuid::new_v4()),
        })),
    )
    .await;
    assert_eq!(
        st1,
        StatusCode::CREATED,
        "day 1 task should succeed: {body1}"
    );

    // 2. Clock rollback attack: wind VirtualClock backwards by 2 hours below DB watermark
    vclock.set(t0 + Duration::hours(2));
    let (st2, body2) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": agent_id.to_string(),
            "agent_version": "1.0.0",
            "input": { "prompt": "rollback task" },
            "idempotency_key": format!("idem-{}", Uuid::new_v4()),
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::FORBIDDEN, "rollback should fail: {body2}");
    assert_eq!(body2["code"], "LICENSE_CLOCK_ROLLBACK");

    // 3. Advance VirtualClock forward to Day 15 (past 14-day expires_at) WITHOUT restart
    vclock.set(t0 + Duration::days(15));
    let (st3, body3) = send_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": agent_id.to_string(),
            "agent_version": "1.0.0",
            "input": { "prompt": "expired task" },
            "idempotency_key": format!("idem-{}", Uuid::new_v4()),
        })),
    )
    .await;
    assert_eq!(st3, StatusCode::FORBIDDEN, "expired should fail: {body3}");
    assert_eq!(body3["code"], "LICENSE_EXPIRED");

    // Read-only observability & audit export endpoints remain accessible
    let (st_health, body_health) =
        send_json(&client, Method::GET, &format!("{base}/v1/health"), None).await;
    assert_eq!(st_health, StatusCode::OK);
    assert_eq!(body_health["license"]["valid"], false);
    assert_eq!(body_health["license"]["detail"], "LICENSE_EXPIRED");

    let (st_audit, _) = send_json(
        &client,
        Method::GET,
        &format!("{base}/v1/audit/export"),
        None,
    )
    .await;
    assert_eq!(st_audit, StatusCode::OK);
}
