//! HTTP control-plane tests for `GET /v1/providers`, `POST /v1/providers`,
//! `GET /v1/providers/{provider_id}`, and `HealthResponse.configured_providers`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use orbit_api::{build_router, AppState, AuthConfig};
use orbit_core::{ProviderAuthScheme, ProviderProtocol, ProviderQuirks};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::{
    HealthResponse, ListProvidersResponse, ProviderResponse, RegisterProviderRequest,
};
use orbit_state::{LocalArtifactStore, SqliteConfig, SqliteStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn providers_http_lists_24_presets_registers_custom_and_hides_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("providers.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));

    let vault = Arc::new(SecretVault::new());
    vault.register("anthropic", "sk-ant-secret-must-never-appear-in-http");
    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig::default()));
    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store) as Arc<dyn orbit_state::StateStore>,
            GatewayConfig::default(),
            vault,
            shaper,
            PricingTable::default(),
        )
        .unwrap(),
    );

    let sup_cfg = SupervisorConfig::new(
        PathBuf::from("orbit_mock_worker"),
        default_ipc_address(tmp.path(), Uuid::new_v4()),
    );
    let sup = Supervisor::new(
        Arc::clone(&store) as Arc<dyn orbit_state::StateStore>,
        sup_cfg,
    );
    let sup_handle = sup.handle();
    let cancel = CancellationToken::new();
    let app = build_router(AppState {
        store: Arc::clone(&store) as Arc<dyn orbit_state::StateStore>,
        artifacts,
        supervisor: sup_handle,
        gateway: Some(gateway),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
    });

    // 1. GET /v1/providers returns all 24 built-in presets without secrets
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/v1/providers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body_str = String::from_utf8_lossy(&body_bytes);
    assert!(!body_str.contains("sk-ant-secret-must-never-appear-in-http"));
    let list: ListProvidersResponse = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(list.providers.len(), 24);
    assert!(
        list.providers
            .iter()
            .find(|p| p.provider_id == "anthropic")
            .unwrap()
            .configured
    );
    assert!(
        list.providers
            .iter()
            .find(|p| p.provider_id == "ollama")
            .unwrap()
            .configured
    );

    // 2. POST /v1/providers registers custom provider
    let custom_req = RegisterProviderRequest {
        provider_id: "corp-gateway".to_string(),
        display_name: "Corp Private Gateway".to_string(),
        protocol: ProviderProtocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:9123/v1".to_string(),
        auth_scheme: ProviderAuthScheme::None,
        default_headers: BTreeMap::new(),
        quirks: ProviderQuirks::default(),
        default_rpm: Some(120),
        default_tpm: Some(250_000),
        enabled: true,
    };
    let post_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/providers")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&custom_req).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(post_resp.status(), StatusCode::CREATED);
    let created: ProviderResponse =
        serde_json::from_slice(&post_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(created.provider_id, "corp-gateway");
    assert!(created.configured);
    assert!(!created.builtin);

    // 3. GET /v1/health includes configured_providers
    let h_resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(h_resp.status(), StatusCode::OK);
    let health: HealthResponse =
        serde_json::from_slice(&h_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let cfg_provs = health.configured_providers.expect("configured_providers");
    assert!(cfg_provs.contains(&"anthropic".to_string()));
    assert!(cfg_provs.contains(&"corp-gateway".to_string()));
    cancel.cancel();
}
