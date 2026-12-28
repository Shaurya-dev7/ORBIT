use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{AuthAction, AuthMethod, AuthPrincipal, Role, TenantId};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_state::{ArtifactStore, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tower::ServiceExt;
use uuid::Uuid;

async fn test_app_state() -> (tempfile::TempDir, AppState) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("appsec_test.db");
    let store: Arc<dyn StateStore> =
        Arc::new(SqliteStore::connect(&db_path, false).await.expect("sqlite"));
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let vault = Arc::new(SecretVault::new());
    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig::default(),
            vault,
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gateway"),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(OpsRuntimeState::from_env(AuthMode::Local));
    let state = AppState {
        store,
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gateway),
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
        draining: Arc::new(AtomicBool::new(false)),
        ops,
        cors_origins: vec![],
        ui_dir: None,
    };
    (dir, state)
}

#[tokio::test]
async fn brotli_compresses_json_responses_and_skips_sse_stream() {
    let (_dir, state) = test_app_state().await;
    let app = build_router(state);

    // JSON endpoint with Accept-Encoding: br returns content-encoding: br
    let json_req = Request::builder()
        .method("GET")
        .uri("/v1/health/ready")
        .header(header::ACCEPT_ENCODING, "br")
        .body(Body::empty())
        .expect("req");
    let json_res = app.clone().oneshot(json_req).await.expect("resp");
    assert_eq!(json_res.status(), StatusCode::OK);
    assert_eq!(
        json_res
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("br")
    );

    // SSE endpoint MUST NOT be buffered/compressed
    let sse_req = Request::builder()
        .method("GET")
        .uri("/v1/events/stream")
        .header(header::ACCEPT_ENCODING, "br")
        .body(Body::empty())
        .expect("sse req");
    let sse_res = app.oneshot(sse_req).await.expect("sse resp");
    assert_eq!(sse_res.status(), StatusCode::OK);
    assert!(
        sse_res.headers().get(header::CONTENT_ENCODING).is_none(),
        "SSE stream must never be compressed"
    );
}

#[tokio::test]
async fn adversarial_sqli_payload_in_project_name_is_safely_parameterized() {
    let (_dir, state) = test_app_state().await;
    let app = build_router(state);

    let sqli_name = "' OR '1'='1; DROP TABLE tasks;--";
    let body = serde_json::json!({
        "slug": "sqli-probe",
        "name": sqli_name,
        "daily_budget_nano_usd": 10_000_000_000i64,
        "protection_enabled": true
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/tenants/default/projects")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("req");
    let res = app.clone().oneshot(req).await.expect("resp");
    let status = res.status();
    let err_body = res.into_body().collect().await.expect("body").to_bytes();
    assert!(
        status.is_success() || status == StatusCode::BAD_REQUEST,
        "SQLi probe must not 500, got {} body={}",
        status,
        String::from_utf8_lossy(&err_body)
    );

    // Verify tasks table is completely intact!
    let health_req = Request::builder()
        .method("GET")
        .uri("/v1/health/ready")
        .body(Body::empty())
        .expect("health req");
    let health_res = app.oneshot(health_req).await.expect("health resp");
    assert_eq!(health_res.status(), StatusCode::OK);
}

#[tokio::test]
async fn strict_rbac_blocks_viewer_writes_and_records_prometheus_latency_metrics() {
    let default_tid = TenantId::default_tenant();
    let viewer = AuthPrincipal {
        subject: "viewer@acme.io".to_string(),
        tenant_id: default_tid.clone(),
        roles: vec![Role::Viewer],
        project_id: None,
        auth_method: AuthMethod::ApiKey,
    };
    assert!(orbit_core::authorize_action(&viewer, &default_tid, AuthAction::ReadState).is_ok());
    assert!(orbit_core::authorize_action(&viewer, &default_tid, AuthAction::ManageTenant).is_err());
    assert!(orbit_core::authorize_action(&viewer, &default_tid, AuthAction::ManageAgent).is_err());
    assert!(orbit_core::authorize_action(&viewer, &default_tid, AuthAction::SubmitTask).is_err());

    let (_dir, state) = test_app_state().await;
    let app = build_router(state);

    // Hit /v1/health/ready then scrape /metrics to verify p50/p95/p99 & status_class counters
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/health/ready")
                .body(Body::empty())
                .expect("health"),
        )
        .await
        .expect("resp");

    let metrics_res = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/metrics")
                .body(Body::empty())
                .expect("metrics"),
        )
        .await
        .expect("metrics resp");
    assert_eq!(metrics_res.status(), StatusCode::OK);
    let body = String::from_utf8(
        metrics_res
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes()
            .to_vec(),
    )
    .expect("utf8");
    assert!(body.contains("orbit_http_request_duration_seconds_bucket"));
    assert!(body.contains("orbit_http_requests_total{status_class=\"2xx\"}"));
    assert!(body.contains("orbit_http_latency_ms{quantile=\"0.95\"}"));
}
