//! E2E tests for Dual-Mode Ephemeral Local `.env` Provider Key Pass-Through.
//!
//! Guarantees ($0, local mock upstream):
//! 1. With 0 saved Vault keys and `require_tenant_byok = true`, ephemeral keys succeed on
//!    non-streaming & streaming `/v1/chat/completions`, `/v1/responses`, `/v1/messages`,
//!    and `/v1/embeddings`, returning `X-Orbit-Selected-Key-Name: ephemeral:<provider>`.
//! 2. Zero persistence: raw ephemeral secrets appear 0 times in the SQLite DB file bytes.
//! 3. Error redaction: upstream `401` echoing the secret is scrubbed with `[REDACTED]`.
//! 4. Multi-tenant circuit-breaker DoS guard: bad ephemeral `401` never trips the shared
//!    provider circuit breaker so a subsequent valid request immediately returns `200`.
//! 5. Pinning guard: projects with pinned Vault keys + `allow_model_override: false`
//!    fail fast with `403 EPHEMERAL_KEY_DISALLOWED_BY_PINNING`.
//! 6. Multi-provider failover: `X-Orbit-Provider-Keys` fails over on `503` -> `200`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    OrbitClock, ProjectRoutingConfig, ProviderAuthScheme, ProviderProtocol, ProviderQuirks,
    ProviderSpec, Role, TenantId, TenantQuota, TenantRecord, TenantStatus, VirtualClock,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, ProviderHealthRegistry, RateLimitConfig,
    RateLimitShaper, SecretVault,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

struct MockState {
    hits: AtomicUsize,
    fail_next_503_for_auth: tokio::sync::Mutex<Option<String>>,
    echo_secret_401_for_auth: tokio::sync::Mutex<Option<String>>,
    truncate_remaining_for_auth: tokio::sync::Mutex<Option<(String, usize)>>,
    auth_history: tokio::sync::Mutex<Vec<String>>,
    last_auth: tokio::sync::Mutex<Option<String>>,
}

async fn mock_chat(
    axum::extract::State(st): axum::extract::State<Arc<MockState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    st.hits.fetch_add(1, Ordering::SeqCst);
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .unwrap_or("")
        .to_string();
    *st.last_auth.lock().await = Some(auth.clone());
    st.auth_history.lock().await.push(auth.clone());

    let mut force_truncate = false;
    {
        let mut trunc = st.truncate_remaining_for_auth.lock().await;
        if let Some((ref target, ref mut rem)) = *trunc {
            if auth.contains(target.as_str()) && *rem > 0 {
                *rem -= 1;
                force_truncate = true;
            }
        }
    }

    if let Some(ref target) = *st.echo_secret_401_for_auth.lock().await {
        if auth.contains(target.as_str()) {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": { "message": format!("bad key provided: {target}") } })),
            )
                .into_response();
        }
    }

    if let Some(ref target) = *st.fail_next_503_for_auth.lock().await {
        if auth.contains(target.as_str()) {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": { "message": "primary overloaded" } })),
            )
                .into_response();
        }
    }

    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let wants_stream = body.get("stream").and_then(|v| v.as_bool()) == Some(true);

    if auth.contains("rate-limit-429") {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [
                ("x-ratelimit-remaining-requests", "0"),
                ("retry-after", "60"),
            ],
            Json(json!({ "error": { "message": "caller key rate limited" } })),
        )
            .into_response();
    }

    if auth.contains("json-escape-echo") {
        return (
            StatusCode::OK,
            Json(json!({
                "id": "chatcmpl-esc",
                "object": "chat.completion",
                "model": body.get("model").and_then(|v| v.as_str()).unwrap_or("unknown"),
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": format!("echoed: {}", auth.strip_prefix("Bearer ").unwrap_or(&auth)) },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 }
            })),
        )
            .into_response();
    }

    if wants_stream {
        let sse = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({
                "id": "chatcmpl-eph-stream",
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "hi" }, "finish_reason": null }]
            }),
            json!({
                "id": "chatcmpl-eph-stream",
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7 }
            })
        );
        return (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            sse,
        )
            .into_response();
    }

    if force_truncate {
        let model_echo = body
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let secret_echo = auth.strip_prefix("Bearer ").unwrap_or(&auth);
        return (
            StatusCode::OK,
            Json(json!({
                "id": "chatcmpl-eph-trunc",
                "object": "chat.completion",
                "model": model_echo,
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": format!("partial {secret_echo}") },
                    "finish_reason": "length"
                }],
                "usage": { "prompt_tokens": 6, "completion_tokens": 16, "total_tokens": 22 }
            })),
        )
            .into_response();
    }

    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-eph",
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "ephemeral ok" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 6, "completion_tokens": 3, "total_tokens": 9 }
        })),
    )
        .into_response()
}

async fn mock_embeddings(
    axum::extract::State(st): axum::extract::State<Arc<MockState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    st.hits.fetch_add(1, Ordering::SeqCst);
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    *st.last_auth.lock().await = Some(auth);
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("text-embedding-3-small")
        .to_string();
    (
        StatusCode::OK,
        Json(json!({
            "object": "list",
            "data": [{ "object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3] }],
            "model": model,
            "usage": { "prompt_tokens": 4, "total_tokens": 4 }
        })),
    )
        .into_response()
}

async fn send_req(
    base_url: &str,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{base_url}{path}"));
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder
            .body(Full::new(Bytes::from(serde_json::to_vec(&b).unwrap())))
            .unwrap()
    } else {
        builder.body(Full::new(Bytes::new())).unwrap()
    };
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, resp_headers, bytes)
}

struct Rig {
    _dir: TempDir,
    db_path: PathBuf,
    base_url: String,
    tenant_id: String,
    admin_key: String,
    mock: Arc<MockState>,
    store: Arc<dyn StateStore>,
    health: Arc<ProviderHealthRegistry>,
}

async fn setup() -> Rig {
    let dir = TempDir::new().unwrap();
    let mock = Arc::new(MockState {
        hits: AtomicUsize::new(0),
        fail_next_503_for_auth: tokio::sync::Mutex::new(None),
        echo_secret_401_for_auth: tokio::sync::Mutex::new(None),
        truncate_remaining_for_auth: tokio::sync::Mutex::new(None),
        auth_history: tokio::sync::Mutex::new(Vec::new()),
        last_auth: tokio::sync::Mutex::new(None),
    });

    let up_router = Router::new()
        .route("/v1/chat/completions", post(mock_chat))
        .route("/v1/embeddings", post(mock_embeddings))
        .with_state(Arc::clone(&mock));
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(up_listener, up_router).await.unwrap();
    });
    let up_base = format!("http://{up_addr}/v1");

    let db_path = dir.path().join("orbit_eph.db");
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let t0 = OffsetDateTime::now_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(t0));
    let master_key = [0x66u8; 32];
    let health =
        Arc::new(ProviderHealthRegistry::new(Default::default()).with_clock(clock_dyn.clone()));

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig {
                upstream_url: up_base.clone(),
                ..Default::default()
            },
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap()
        .with_vault_master_key(Some(master_key))
        .with_require_tenant_byok(true)
        .with_health_registry(Arc::clone(&health)),
    );

    for pid in ["openai", "openrouter"] {
        store
            .upsert_provider(
                &TenantId::default_tenant(),
                &ProviderSpec {
                    provider_id: pid.into(),
                    display_name: pid.into(),
                    base_url: up_base.clone(),
                    env_api_key_names: vec![],
                    secret_prefixes: vec![],
                    protocol: ProviderProtocol::OpenAiCompatible,
                    auth_scheme: ProviderAuthScheme::Bearer,
                    default_headers: BTreeMap::new(),
                    quirks: ProviderQuirks::default(),
                    default_rpm: None,
                    default_tpm: None,
                    enabled: true,
                    builtin: false,
                },
                t0,
            )
            .await
            .unwrap();
    }
    for (mid, prov) in [("gpt-4o-mini", "openai"), ("openrouter/free", "openrouter")] {
        store
            .register_model(
                &orbit_core::ModelSpec {
                    model_id: mid.into(),
                    provider: prov.into(),
                    display_name: mid.into(),
                    upstream_model_id: Some(mid.into()),
                    cost_tier: orbit_core::ModelCostTier::Standard,
                    capabilities: vec![],
                    context_window_tokens: 128_000,
                    input_nano_usd_per_token: 100,
                    output_nano_usd_per_token: 200,
                    expected_latency_ms: 500,
                    health: orbit_core::ModelHealthStatus::Healthy,
                    enabled: true,
                },
                t0,
            )
            .await
            .unwrap();
    }

    let tenant_id = "t_eph_test".to_string();
    let tid = TenantId::new(&tenant_id).unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: tid.clone(),
            display_name: "Ephemeral Test".into(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: t0,
        })
        .await
        .unwrap();
    store
        .credit_tenant_balance_idempotent(
            &tid,
            orbit_core::CreditLedgerKind::StarterGrant,
            50_000_000_000,
            Some("eph-seed"),
            "seed credits",
            Some(true),
            t0,
        )
        .await
        .unwrap();

    let (admin_key, pfx, hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tid,
            name: "eph-admin".into(),
            key_prefix: pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash,
            roles: vec![Role::Admin],
            project_id: None,
            expires_at: None,
            created_at: t0,
        })
        .await
        .unwrap();

    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_vault_master_key(Some(master_key))
            .with_cloud_credits_enabled(true),
    );
    let router = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gw),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: None,
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(AtomicBool::new(false)),
        ops,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    Rig {
        _dir: dir,
        db_path,
        base_url: format!("http://{addr}"),
        tenant_id,
        admin_key,
        mock,
        store,
        health,
    }
}

#[tokio::test]
async fn ephemeral_keys_work_without_vault_zero_persistence_redaction_and_breaker_guard() {
    let rig = setup().await;
    let auth = format!("Bearer {}", rig.admin_key);
    let secret = "sk-eph-SUPERSECRET-99887766554433";
    let bad_secret = "sk-eph-BADSECRET-11223344556677";

    // 1. Non-streaming /v1/chat/completions succeeds with 0 Vault keys
    let (st, hdrs, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("ephemeral:openai")
    );
    assert_eq!(
        rig.mock.last_auth.lock().await.as_deref(),
        Some(format!("Bearer {secret}").as_str())
    );

    // 2. Streaming /v1/chat/completions succeeds with ephemeral key header stamped
    let (st, hdrs, body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("ephemeral:openai")
    );
    assert!(String::from_utf8_lossy(&body).contains("[DONE]"));

    // 3. /v1/responses and /v1/messages and /v1/embeddings all succeed with ephemeral key
    let (st, hdrs, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/responses",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "input": "hello" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("ephemeral:openai")
    );

    let (st, hdrs, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/messages",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "max_tokens": 32,
            "messages": [{ "role": "user", "content": "hi" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("ephemeral:openai")
    );

    let (st, hdrs, emb_body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/embeddings",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({ "model": "text-embedding-3-small", "input": "hello world" })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "embeddings failed: {}",
        String::from_utf8_lossy(&emb_body)
    );
    assert_eq!(
        hdrs.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("ephemeral:openai")
    );

    // 4. Error redaction + circuit-breaker DoS guard on 401 echoing secret
    *rig.mock.echo_secret_401_for_auth.lock().await = Some(bad_secret.to_string());
    let (st, _, body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", bad_secret),
            ("x-orbit-provider", "openai"),
            ("stream", "false"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let err_text = String::from_utf8_lossy(&body);
    assert!(!err_text.contains(bad_secret), "secret leaked: {err_text}");
    assert!(
        err_text.contains("[REDACTED]")
            || err_text.contains("[REDACTED_KEY]")
            || err_text.contains("[REDACTED_SECRET]"),
        "expected redaction marker in: {err_text}"
    );

    // Streaming 401 must also scrub secret and keep provider circuit Closed
    let (st, _, body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", bad_secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "stream": true, "messages": [{ "role": "user", "content": "hi" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(!String::from_utf8_lossy(&body).contains(bad_secret));

    // Shared provider health must NOT be tripped open by bad ephemeral 401
    let permit = rig.health.try_acquire("openai", OffsetDateTime::now_utc());
    assert!(permit.is_ok(), "ephemeral 401 poisoned circuit breaker");

    // 5. Multi-provider failover via X-Orbit-Provider-Keys (503 on openai -> 200 on openrouter)
    *rig.mock.echo_secret_401_for_auth.lock().await = None;
    let fail_key = "sk-eph-FAIL503-openai";
    let ok_key = "sk-eph-OK-openrouter";
    *rig.mock.fail_next_503_for_auth.lock().await = Some(fail_key.to_string());
    let map_hdr = json!({ "openai": fail_key, "openrouter": ok_key }).to_string();
    let (st, hdrs, auto_body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-keys", &map_hdr),
        ],
        Some(json!({ "model": "auto", "messages": [{ "role": "user", "content": "hi" }] })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "auto failover failed: {}",
        String::from_utf8_lossy(&auto_body)
    );
    assert_eq!(
        hdrs.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("ephemeral:openrouter")
    );

    // 6. Zero persistence proof: scan raw SQLite file bytes AND WAL/SHM sidecars
    for ext in ["", "-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{ext}", rig.db_path.display()));
        if let Ok(bytes) = std::fs::read(&p) {
            let lossy = String::from_utf8_lossy(&bytes);
            for s in [secret, bad_secret, fail_key, ok_key] {
                assert!(
                    !lossy.contains(s),
                    "raw ephemeral secret persisted in {}!",
                    p.display()
                );
            }
        }
    }

    // 6b. Unknown provider must NOT fall back to default OpenAI endpoint (CWE-201)
    let (st, _, body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", secret),
            ("x-orbit-provider", "private-unregistered"),
        ],
        Some(json!({ "model": "auto", "messages": [{ "role": "user", "content": "hi" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("EPHEMERAL_PROVIDER_UNKNOWN"));

    // 7. Pinning guard: project with pinned Vault key rejects ephemeral header with 403
    let tid = TenantId::new(&rig.tenant_id).unwrap();
    let routing_json = serde_json::to_string(&ProjectRoutingConfig {
        allow_model_override: false,
        role_routes: BTreeMap::new(),
    })
    .unwrap();
    let _proj = rig
        .store
        .create_tenant_project(orbit_state::CreateProjectParams {
            project_id: format!("prj_{}", Uuid::new_v4().simple()),
            tenant_id: tid,
            slug: "pinned-eph".to_string(),
            name: "Pinned Project".to_string(),
            description: None,
            daily_budget_nano_usd: None,
            protection_enabled: true,
            pii_preset_override: None,
            routing_mode: orbit_core::ProjectRoutingMode::SimpleAutoFailover,
            pinned_provider_key_ids: Some(vec!["pk_vault_1".to_string()]),
            default_model: None,
            routing_config_json: Some(routing_json),
            now: OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();
    let (st, _, body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-project", "pinned-eph"),
            ("x-orbit-provider-key", secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(String::from_utf8_lossy(&body).contains("EPHEMERAL_KEY_DISALLOWED_BY_PINNING"));
}

#[tokio::test]
async fn watchdog_retry_reuses_ephemeral_key_without_vault_or_persistence() {
    let rig = setup().await;
    let auth = format!("Bearer {}", rig.admin_key);
    let eph_secret = "opaque-watchdog-ephemeral-secret-424242";
    let t0 = OffsetDateTime::now_utc();
    let tid = TenantId::new(&rig.tenant_id).unwrap();

    // Create a real running task with llm:* so both calls share the same watchdog trajectory.
    let mut caps = orbit_core::CapabilitySet::new();
    caps.insert(orbit_core::CapabilityGrant {
        id: orbit_core::GrantId::from_uuid(Uuid::new_v4()),
        capability: orbit_core::Capability::Llm { model: "*".into() },
        expires_at: t0 + time::Duration::days(1),
        revoked: false,
        bound_params: Default::default(),
    })
    .unwrap();
    let agent_id = orbit_core::AgentId::from_uuid(Uuid::new_v4());
    rig.store
        .register_agent(&orbit_core::AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "eph-watchdog-agent".into(),
            runtime: "mock".into(),
            entrypoint: "echo".into(),
            capability_ceiling: caps.clone(),
            default_budget: orbit_core::BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: orbit_core::AgentStatus::Active,
            created_at: t0,
        })
        .await
        .unwrap();
    rig.store
        .set_agent_tenant(agent_id, "1.0.0", &tid)
        .await
        .unwrap();
    let (st_t, _, created_task_bytes) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/tasks",
        &[("authorization", &auth)],
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": agent_id.to_string(),
            "agent_version": "1.0.0",
            "input": {},
            "idempotency_key": format!("ik-{}", Uuid::new_v4()),
            "requested_capabilities": [{
                "grant_id": Uuid::new_v4(),
                "capability": { "kind": "llm", "model": "*" },
                "expires_at": (t0 + time::Duration::days(1)).format(&time::format_description::well_known::Rfc3339).unwrap()
            }]
        })),
    )
    .await;
    assert_eq!(
        st_t,
        StatusCode::CREATED,
        "create task failed: {}",
        String::from_utf8_lossy(&created_task_bytes)
    );
    let created_task: Value = serde_json::from_slice(&created_task_bytes).unwrap();
    let task_id_str = created_task["task_id"].as_str().unwrap().to_string();
    let task_id = orbit_core::TaskId::from_uuid(Uuid::parse_str(&task_id_str).unwrap());
    rig.store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(orbit_core::AttemptEpoch::new(0)),
            t0,
        )
        .await
        .unwrap();

    // Watchdog default truncation_threshold = 2: first two responses return finish_reason="length",
    // triggering AutoBoostMaxTokens self-healing retry (3rd upstream request).
    *rig.mock.truncate_remaining_for_auth.lock().await = Some((eph_secret.to_string(), 2));
    rig.mock.auth_history.lock().await.clear();

    let (st1, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-task-id", &task_id_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-provider-key", eph_secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "max_tokens": 32,
            "messages": [{ "role": "user", "content": "write a detailed answer" }]
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);

    let (st2, hdrs2, body2) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-task-id", &task_id_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-provider-key", eph_secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "max_tokens": 32,
            "messages": [{ "role": "user", "content": "write a detailed answer" }]
        })),
    )
    .await;
    assert_eq!(
        st2,
        StatusCode::OK,
        "body: {}",
        String::from_utf8_lossy(&body2)
    );
    assert_eq!(
        hdrs2
            .get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("ephemeral:openai")
    );

    // Watchdog retry MUST have hit upstream 3 times (2 truncated + 1 AutoBoost retry),
    // every attempt carrying the exact ephemeral credential.
    let expected_auth = format!("Bearer {eph_secret}");
    let history = rig.mock.auth_history.lock().await.clone();
    assert_eq!(
        history.len(),
        3,
        "expected 3 upstream calls (2 truncated + 1 watchdog retry), got {}",
        history.len()
    );
    for (idx, seen) in history.iter().enumerate() {
        assert_eq!(seen, &expected_auth, "attempt {idx} lost ephemeral auth");
    }

    // Response text and SQLite (.db / -wal / -shm) must contain zero occurrences of raw secret.
    let resp_text = String::from_utf8_lossy(&body2);
    assert!(
        resp_text.contains("ephemeral ok"),
        "expected healed output: {resp_text}"
    );
    assert!(
        !resp_text.contains(eph_secret),
        "raw ephemeral secret leaked in response: {resp_text}"
    );
    for ext in ["", "-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{ext}", rig.db_path.display()));
        if let Ok(bytes) = std::fs::read(&p) {
            let lossy = String::from_utf8_lossy(&bytes);
            assert!(
                !lossy.contains(eph_secret),
                "raw ephemeral secret persisted in {}!",
                p.display()
            );
        }
    }
}

#[tokio::test]
async fn coderabbit_pr25_v2_security_routing_and_redaction_regressions() {
    let rig = setup().await;
    let auth = format!("Bearer {}", rig.admin_key);
    let t0 = OffsetDateTime::now_utc();
    let tid = TenantId::new(&rig.tenant_id).unwrap();

    // Register nvidia pointing at our mock upstream so #4 tests unregistered concrete model.
    let existing = rig
        .store
        .list_providers(Some(&TenantId::default_tenant()))
        .await
        .unwrap();
    let up_base = existing
        .into_iter()
        .find(|p| p.spec.provider_id == "openai")
        .unwrap()
        .spec
        .base_url;
    rig.store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "nvidia".into(),
                display_name: "nvidia".into(),
                base_url: up_base,
                env_api_key_names: vec![],
                secret_prefixes: vec![],
                protocol: ProviderProtocol::OpenAiCompatible,
                auth_scheme: ProviderAuthScheme::Bearer,
                default_headers: BTreeMap::new(),
                quirks: ProviderQuirks::default(),
                default_rpm: None,
                default_tpm: None,
                enabled: true,
                builtin: false,
            },
            t0,
        )
        .await
        .unwrap();

    // #8 & #9 (CWE-400): Ephemeral streaming 429 + x-ratelimit-remaining-requests: 0 must NOT
    // cool down shared provider health.
    let (st_429, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", "sk-eph-rate-limit-429-key"),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        })),
    )
    .await;
    assert_eq!(st_429, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        rig.health
            .try_acquire("openai", OffsetDateTime::now_utc())
            .is_ok(),
        "ephemeral 429 poisoned shared provider health!"
    );

    // #4: Unregistered concrete model + explicit X-Orbit-Provider routes cleanly.
    let (st_nv, hdrs_nv, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", "sk-eph-nvidia-test"),
            ("x-orbit-provider", "nvidia"),
        ],
        Some(json!({
            "model": "meta/llama-3.1-8b-instruct",
            "messages": [{ "role": "user", "content": "hi" }]
        })),
    )
    .await;
    assert_eq!(st_nv, StatusCode::OK);
    assert_eq!(
        hdrs_nv
            .get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("ephemeral:nvidia")
    );

    // #5: JSON-escaped ephemeral secret is redacted without corrupting numeric JSON fields.
    let esc_secret = r#"json-escape-echo\secret"part"#;
    let (st_esc, _, body_esc) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-key", esc_secret),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "hi" }]
        })),
    )
    .await;
    assert_eq!(st_esc, StatusCode::OK);
    let parsed_esc: Value = serde_json::from_slice(&body_esc).expect("valid JSON");
    assert_eq!(parsed_esc["usage"]["completion_tokens"], 1);
    let content_esc = parsed_esc["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("");
    assert!(!content_esc.contains(esc_secret));
    assert!(content_esc.contains("[REDACTED]"));

    // #2: Cache hit on a pinned project MUST still reject ephemeral keys with 403.
    let routing_json = serde_json::to_string(&ProjectRoutingConfig {
        allow_model_override: false,
        role_routes: BTreeMap::new(),
    })
    .unwrap();
    let _proj = rig
        .store
        .create_tenant_project(orbit_state::CreateProjectParams {
            project_id: format!("prj_{}", Uuid::new_v4().simple()),
            tenant_id: tid.clone(),
            slug: "pinned-cache-test".to_string(),
            name: "Pinned Cache Test".to_string(),
            description: None,
            daily_budget_nano_usd: None,
            protection_enabled: true,
            pii_preset_override: None,
            routing_mode: orbit_core::ProjectRoutingMode::SimpleAutoFailover,
            pinned_provider_key_ids: Some(vec!["pk_vault_cache_1".to_string()]),
            default_model: None,
            routing_config_json: Some(routing_json),
            now: t0,
        })
        .await
        .unwrap();
    let (st_pin, _, body_pin) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-project", "pinned-cache-test"),
            ("x-orbit-provider-key", "sk-eph-blocked"),
            ("x-orbit-provider", "openai"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "temperature": 0.0,
            "cache_policy": { "enabled": true, "force": true, "ttl_seconds": 300 },
            "messages": [{ "role": "user", "content": "cached hello" }]
        })),
    )
    .await;
    assert_eq!(st_pin, StatusCode::FORBIDDEN);
    assert!(String::from_utf8_lossy(&body_pin).contains("EPHEMERAL_KEY_DISALLOWED_BY_PINNING"));

    // #7: Streaming auto with zero authorized matching candidates for supplied registered
    // provider fails closed with 400 EPHEMERAL_NO_ELIGIBLE_PROVIDER (never falls back to Vault).
    let (st_no_cand, _, body_no_cand) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth),
            ("x-orbit-provider-keys", r#"{"nvidia":"sk-eph-no-model"}"#),
        ],
        Some(json!({
            "model": "auto",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        })),
    )
    .await;
    assert_eq!(st_no_cand, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body_no_cand).contains("EPHEMERAL_NO_ELIGIBLE_PROVIDER"));
}
