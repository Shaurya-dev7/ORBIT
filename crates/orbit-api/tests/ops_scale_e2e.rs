//! Phase O4.1 Production Operations & Multi-Replica Scale E2E tests:
//! 1. Background TTL, retention & safe orphaned-artifact GC (`run_gc_pass`)
//! 2. Control-plane API rate limiter & 401 brute-force guard
//! 3. Native Prometheus / OpenMetrics `GET /metrics` scrape & bearer guard
//! 4. Multi-replica provider cooldown sync (`ProviderCooldownSignal`)

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, CapabilitySet, CheckpointKind,
    CheckpointRecord, ConflictPolicy, ContentDigest, IdempotencyKey, ParsedRateLimitHint,
    PayloadRef, ProviderCooldownSignal, ProviderHealthConfig, Role, StateAcl, StateScope, StepKey,
    TaskId, TenantId, UpstreamErrorKind, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, ProviderHealthRegistry, RateLimitConfig,
    RateLimitShaper, SecretVault,
};
use orbit_state::{
    run_gc_pass, ArtifactStore, CreateApiKeyParams, GcConfig, LocalArtifactStore, SqliteStore,
    StateCallerContext, StateStore, SubmitTaskParams, WriteStateParams,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::{Duration, OffsetDateTime};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn send_req(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    method: Method,
    url: &str,
    bearer: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Option<String>, String) {
    let mut builder = Request::builder().method(method).uri(url);
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(v.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let resp = client
        .request(builder.body(req_body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(raw.to_vec()).unwrap();
    (status, retry_after, text)
}

#[tokio::test]
async fn gc_pass_reclaims_expired_state_and_old_orphans_preserving_live_and_fresh() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("gc.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let now = OffsetDateTime::now_utc();

    let aid = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".into(),
            name: "gc-agent".into(),
            runtime: "mock".into(),
            entrypoint: "noop".into(),
            capability_ceiling: CapabilitySet::new(),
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
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf,
            agent_id: aid,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("gc-k1").unwrap(),
            request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();

    // 1. Live referenced artifact in a checkpoint (even if old, must NEVER be deleted)
    let live_pref = artifacts
        .put_bytes(b"live-checkpoint-payload")
        .await
        .unwrap();
    let live_digest = match &live_pref {
        PayloadRef::Blob { digest, .. } => digest.clone(),
        PayloadRef::Inline { .. } => panic!("expected blob"),
    };
    store
        .commit_checkpoint(
            &CheckpointRecord {
                task_id: tid,
                step_key: StepKey::new("s1").unwrap(),
                attempt_epoch: AttemptEpoch::new(0),
                schema_version: 1,
                kind: CheckpointKind::Step,
                payload_ref: live_pref.clone(),
                payload_digest: live_digest.clone(),
                request_digest: None,
                cost_nano_usd: orbit_core::NanoUsd::ZERO,
                created_at: now,
            },
            now,
        )
        .await
        .unwrap();

    // 2. Fresh unreferenced artifact (created right now -> inside 3600s grace window, must be kept)
    let fresh_pref = artifacts
        .put_bytes(b"fresh-unreferenced-payload")
        .await
        .unwrap();
    let fresh_digest = match &fresh_pref {
        PayloadRef::Blob { digest, .. } => digest.clone(),
        PayloadRef::Inline { .. } => panic!("expected blob"),
    };

    // 3. Old unreferenced artifact (written and backdated or GC run in the future)
    let old_pref = artifacts.put_bytes(b"old-orphan-payload").await.unwrap();
    let old_digest = match &old_pref {
        PayloadRef::Blob { digest, .. } => digest.clone(),
        PayloadRef::Inline { .. } => panic!("expected blob"),
    };
    // Backdate old_digest file mtime by 2 hours using std::fs::File::set_modified
    let old_path = dir
        .path()
        .join("artifacts")
        .join(&old_digest.as_str()[..2])
        .join(old_digest.as_str());
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&old_path)
        .unwrap()
        .set_modified(two_hours_ago)
        .unwrap();

    // 4. Expired shared_state entry (ttl = 1s, run GC at now + 10s)
    store
        .write_shared_state(WriteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "ephemeral_key".into(),
            value: json!({"v": 1}),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::RejectStale),
            acl: Some(StateAcl::default_for_scope(StateScope::Workflow, "gc")),
            base_value: None,
            ttl_seconds: Some(1),
            summary: Some("ephemeral".into()),
            tags: vec!["gc".into()],
            embedding: None,
            embedding_model: None,
            tenant_id: Some(TenantId::default_tenant()),
            caller: StateCallerContext {
                task_id: None,
                attempt_epoch: None,
                principals: vec!["gc".into()],
            },
            now,
        })
        .await
        .unwrap();

    let gc_now = now + Duration::seconds(10);
    let report = run_gc_pass(
        store.as_ref(),
        artifacts.as_ref(),
        &GcConfig {
            event_retention_days: 0,
            artifact_gc_enabled: true,
            min_artifact_age_secs: 3600,
        },
        gc_now,
    )
    .await
    .unwrap();

    assert_eq!(report.expired_state_deleted, 1);
    assert_eq!(report.old_events_deleted, 0);
    assert_eq!(report.artifacts_deleted, 1);
    assert!(report.wal_checkpointed);

    // Verify live & fresh artifacts survive; old orphan is gone
    assert!(artifacts.exists(&live_digest).await.unwrap());
    assert!(artifacts.exists(&fresh_digest).await.unwrap());
    assert!(!artifacts.exists(&old_digest).await.unwrap());
}

#[tokio::test]
async fn rate_limiter_brute_force_guard_and_prometheus_metrics_scrape() {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("ops.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let sup_cfg = SupervisorConfig::new(
        "orbit_mock_worker".into(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let now = OffsetDateTime::now_utc();

    let (valid_key, pfx, hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "ops-admin".into(),
            project_id: None,
            key_prefix: pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap(),
    );
    // Trip openai cooldown so /metrics reports circuit_state == 2
    let guard = gw.health_registry().try_acquire("openai", now).unwrap();
    guard.finish_failure(
        UpstreamErrorKind::RateLimited,
        &ParsedRateLimitHint {
            retry_after_secs: Some(30),
            ..Default::default()
        },
        now,
    );

    let limiter = Arc::new(ApiRateLimiter::new(ApiRateLimitConfig {
        requests_per_sec: 2,
        burst: 2,
        auth_fail_max_per_min: 3,
    }));
    let ops = Arc::new(OpsRuntimeState::with_rate_limiter(
        limiter,
        Some("prom-secret-token".to_string()),
    ));
    ops.gc_runs_total.store(7, Ordering::Relaxed);
    let draining = Arc::new(AtomicBool::new(false));

    let app = build_router(AppState {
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
        draining: Arc::clone(&draining),
        ops: Arc::clone(&ops),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let client = Client::builder(TokioExecutor::new()).build_http();

    // 1. /metrics requires bearer token when configured
    let (st_m_unauth, _, _) = send_req(
        &client,
        Method::GET,
        &format!("{base}/metrics"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st_m_unauth, StatusCode::UNAUTHORIZED);

    let (st_m_ok, _, prom_body) = send_req(
        &client,
        Method::GET,
        &format!("{base}/metrics"),
        Some("prom-secret-token"),
        &[],
        None,
    )
    .await;
    assert_eq!(st_m_ok, StatusCode::OK);
    assert!(prom_body.contains("# TYPE orbit_up gauge"));
    assert!(prom_body.contains("orbit_up 1"));
    assert!(prom_body.contains("orbit_draining 0"));
    assert!(prom_body.contains("orbit_gc_runs_total 7"));
    assert!(prom_body.contains("orbit_provider_circuit_state{provider=\"openai\"} 2"));

    // 2. Flip draining=true -> orbit_draining flips to 1
    draining.store(true, Ordering::SeqCst);
    let (_, _, prom_drain) = send_req(
        &client,
        Method::GET,
        &format!("{base}/metrics"),
        Some("prom-secret-token"),
        &[],
        None,
    )
    .await;
    assert!(prom_drain.contains("orbit_draining 1"));

    // 3. Brute-force 401 guard from IP 198.51.100.10 (max=3) -> 4th invalid attempt returns 429
    for _ in 0..3 {
        let (st, _, _) = send_req(
            &client,
            Method::GET,
            &format!("{base}/v1/agents"),
            Some("orb_invalid_key"),
            &[("x-forwarded-for", "198.51.100.10")],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let (st_bf, retry_bf, body_bf) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/agents"),
        Some("orb_invalid_key"),
        &[("x-forwarded-for", "198.51.100.10")],
        None,
    )
    .await;
    assert_eq!(st_bf, StatusCode::TOO_MANY_REQUESTS);
    assert!(retry_bf.is_some());
    let err_bf: Value = serde_json::from_str(&body_bf).unwrap();
    assert_eq!(err_bf["code"], "RATE_LIMITED");

    // 4. Valid tenant key from another IP succeeds for burst=2, then hits 429 RATE_LIMITED
    for _ in 0..2 {
        let (st, _, _) = send_req(
            &client,
            Method::GET,
            &format!("{base}/v1/agents"),
            Some(&valid_key),
            &[("x-forwarded-for", "203.0.113.5")],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st_rl, retry_rl, body_rl) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/agents"),
        Some(&valid_key),
        &[("x-forwarded-for", "203.0.113.5")],
        None,
    )
    .await;
    assert_eq!(st_rl, StatusCode::TOO_MANY_REQUESTS);
    assert!(retry_rl.is_some());
    let err_rl: Value = serde_json::from_str(&body_rl).unwrap();
    assert_eq!(err_rl["code"], "RATE_LIMITED");

    // 5. /v1/health/live remains exempt (200) even when rate limited
    let (st_live, _, _) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/health/live"),
        None,
        &[("x-forwarded-for", "203.0.113.5")],
        None,
    )
    .await;
    assert_eq!(st_live, StatusCode::OK);
}

#[test]
fn multi_replica_provider_cooldown_sync_is_monotonic_and_ignores_self_echo() {
    let now = OffsetDateTime::now_utc();
    let replica_a =
        ProviderHealthRegistry::with_instance_id("replica-a", ProviderHealthConfig::default());
    let replica_b =
        ProviderHealthRegistry::with_instance_id("replica-b", ProviderHealthConfig::default());

    let published: Arc<Mutex<Vec<ProviderCooldownSignal>>> = Arc::new(Mutex::new(Vec::new()));
    let pub_clone = Arc::clone(&published);
    replica_a.set_cooldown_publisher(Arc::new(move |sig| {
        pub_clone.lock().unwrap().push(sig);
    }));

    // Replica A trips 429 Retry-After: 45s on "openai"
    let guard = replica_a.try_acquire("openai", now).unwrap();
    guard.finish_failure(
        UpstreamErrorKind::RateLimited,
        &ParsedRateLimitHint {
            retry_after_secs: Some(45),
            ..Default::default()
        },
        now,
    );

    let signals = published.lock().unwrap().clone();
    assert_eq!(signals.len(), 1);
    let sig = &signals[0];
    assert_eq!(sig.origin_instance_id, "replica-a");
    assert_eq!(sig.provider_id, "openai");

    // Self-echo to Replica A is ignored
    assert!(!replica_a.apply_remote_cooldown(sig, now));

    // Deliver serialized signal to Replica B -> immediately opens circuit with ~45s cooldown
    let wire = serde_json::to_string(sig).unwrap();
    let decoded: ProviderCooldownSignal = serde_json::from_str(&wire).unwrap();
    assert!(replica_b.apply_remote_cooldown(&decoded, now));

    let snap_b = replica_b.snapshot_provider("openai", now);
    assert_eq!(snap_b.circuit_state, "open");
    assert!(snap_b.cooldown_remaining_secs >= 40);

    // Shorter remote cooldown (10s) must NEVER shorten Replica B's existing 45s cooldown
    let shorter = ProviderCooldownSignal {
        origin_instance_id: "replica-c".to_string(),
        provider_id: "openai".to_string(),
        cooldown_until_unix_secs: (now + Duration::seconds(10)).unix_timestamp(),
        reason: "shorter".to_string(),
    };
    assert!(!replica_b.apply_remote_cooldown(&shorter, now));
    assert!(
        replica_b
            .snapshot_provider("openai", now)
            .cooldown_remaining_secs
            >= 40
    );

    // Longer remote cooldown (90s) DOES extend it
    let longer = ProviderCooldownSignal {
        origin_instance_id: "replica-c".to_string(),
        provider_id: "openai".to_string(),
        cooldown_until_unix_secs: (now + Duration::seconds(90)).unix_timestamp(),
        reason: "longer".to_string(),
    };
    assert!(replica_b.apply_remote_cooldown(&longer, now));
    assert!(
        replica_b
            .snapshot_provider("openai", now)
            .cooldown_remaining_secs
            >= 85
    );

    let _unused: HashSet<String> = HashSet::new();
}
