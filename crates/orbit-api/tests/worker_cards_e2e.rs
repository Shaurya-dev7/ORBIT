//! End-to-end tests for Feature 2 Phase F2.1: Compiled, content-addressed Worker Cards.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OpsRuntimeState};
use orbit_core::{
    Capability, ContentDigest, NanoUsd, Role, TaskId, TenantId, WildcardPolicy, WorkerCardId,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

struct Harness {
    app: axum::Router,
    store: Arc<dyn StateStore>,
    key_a: String,
    key_b: String,
    tenant_a: TenantId,
    _dir: tempfile::TempDir,
}

async fn setup() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("orbit_wc.db");
    let art_dir = dir.path().join("artifacts");
    std::fs::create_dir_all(&art_dir).unwrap();

    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(&art_dir));
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let now = OffsetDateTime::now_utc();
    let tenant_a = TenantId::new("wc-alpha").unwrap();
    let tenant_b = TenantId::new("wc-beta").unwrap();
    for t in [&tenant_a, &tenant_b] {
        store
            .create_tenant(&orbit_core::TenantRecord {
                tenant_id: t.clone(),
                display_name: t.as_str().to_string(),
                status: orbit_core::TenantStatus::Active,
                quota: orbit_core::TenantQuota::default(),
                created_at: now,
            })
            .await
            .unwrap();
    }
    let key_a = format!("orb_key_{}", Uuid::new_v4().simple());
    let key_b = format!("orb_key_{}", Uuid::new_v4().simple());
    for (t, raw) in [(&tenant_a, &key_a), (&tenant_b, &key_b)] {
        store
            .create_api_key(CreateApiKeyParams {
                key_id: Uuid::new_v4(),
                tenant_id: t.clone(),
                name: "test".to_string(),
                project_id: None,
                key_prefix: raw[..12].to_string(),
                key_suffix: None,
                key_hash_sha256: orbit_core::sha256_hex(raw.as_bytes()),
                encrypted_secret_blob: None,
                roles: vec![Role::Admin],
                expires_at: Some(now + Duration::days(30)),
                created_at: now,
            })
            .await
            .unwrap();
    }

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let cfg = SupervisorConfig::new(std::path::PathBuf::from("orbit_mock_worker"), ipc_addr);
    let sup = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let auth_config = AuthConfig {
        mode: AuthMode::ApiKey,
        ..AuthConfig::default()
    };
    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup.handle(),
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config,
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::new(OpsRuntimeState::default()),
    });

    Harness {
        app,
        store,
        key_a,
        key_b,
        tenant_a,
        _dir: dir,
    }
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"));
    let req_body = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(b.body(req_body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json_val: Value =
        serde_json::from_slice(&bytes).unwrap_or(json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, json_val)
}

async fn register_agent_for_tenant(
    h: &Harness,
    tenant: &TenantId,
    bearer: &str,
    model: &str,
) -> Uuid {
    let agent_id = Uuid::new_v4();
    let now = OffsetDateTime::now_utc();
    let exp = (now + Duration::days(30))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let (status, body) = send(
        &h.app,
        "POST",
        "/v1/agents",
        bearer,
        Some(json!({
            "agent_id": agent_id,
            "version": "1.0.0",
            "name": "wc-agent",
            "runtime": "python",
            "entrypoint": "main.py",
            "checkpoint_schema_version": 1,
            "capability_ceiling": [
                { "grant_id": Uuid::new_v4(), "capability": Capability::llm(model, WildcardPolicy::Deny).unwrap(), "expires_at": exp },
                { "grant_id": Uuid::new_v4(), "capability": Capability::fs_read("/src/*", WildcardPolicy::Deny).unwrap(), "expires_at": exp },
                { "grant_id": Uuid::new_v4(), "capability": Capability::fs_write("/src/*", WildcardPolicy::Deny).unwrap(), "expires_at": exp },
                { "grant_id": Uuid::new_v4(), "capability": Capability::fs_write("/docs/*", WildcardPolicy::Deny).unwrap(), "expires_at": exp }
            ],
            "default_budget": { "cost_nano_usd": 1_000_000_000 }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "agent register failed: {body}");
    let _ = h
        .store
        .set_agent_tenant(orbit_core::AgentId::from_uuid(agent_id), "1.0.0", tenant)
        .await;
    agent_id
}

#[tokio::test]
async fn test_1_yaml_registration_dry_run_and_idempotency() {
    let h = setup().await;
    let yaml = r#"
schema_version: orbit.worker_card.v1
slug: yaml-fixer
display_name: YAML Fixer
harness_kind: coding_agent
model_pin: anthropic/claude-sonnet-4
max_budget_nano_usd: 200000000
max_steps: 15
sandbox_enforcement_policy: allow_dev_fallback
workspace_mounts:
  - path_globs: ["src/*"]
    access: read_write
schedule_eligible: false
verifier_policy_hash: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"#;

    let (st_val, dry) = send(
        &h.app,
        "POST",
        "/v1/worker-cards/validate",
        &h.key_a,
        Some(json!({ "manifest_yaml": yaml })),
    )
    .await;
    assert_eq!(st_val, StatusCode::OK, "validate failed: {dry}");
    assert_eq!(dry["valid"], true);

    let (st_reg, reg) = send(
        &h.app,
        "POST",
        "/v1/worker-cards",
        &h.key_a,
        Some(json!({ "manifest_yaml": yaml })),
    )
    .await;
    assert_eq!(st_reg, StatusCode::CREATED, "register failed: {reg}");
    assert_eq!(reg["version_seq"], 1);
    assert_eq!(reg["card_digest"], dry["card_digest"]);
    assert_eq!(reg["trust_states_by_risk"]["read_only"], "manual");
    assert_eq!(reg["trust_states_by_risk"]["irreversible_wide"], "manual");

    let (st_dup, dup) = send(
        &h.app,
        "POST",
        "/v1/worker-cards",
        &h.key_a,
        Some(json!({ "manifest_yaml": yaml })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::OK, "dup register failed: {dup}");
    assert_eq!(dup["card_id"], reg["card_id"]);
}

#[tokio::test]
async fn test_2_mutation_mints_new_digest_locked_at_manual() {
    let h = setup().await;
    let base = json!({
        "manifest": {
            "schema_version": "orbit.worker_card.v1",
            "slug": "mut-worker",
            "display_name": "Mut Worker",
            "harness_kind": "coding_agent",
            "model_pin": "anthropic/claude-sonnet-4",
            "max_budget_nano_usd": 200_000_000,
            "max_steps": 10,
            "sandbox_enforcement_policy": "allow_dev_fallback",
            "workspace_mounts": [{ "path_globs": ["src/*"], "access": "read_write" }],
            "verifier_policy_hash": "b".repeat(64)
        }
    });
    let (st1, v1) = send(
        &h.app,
        "POST",
        "/v1/worker-cards",
        &h.key_a,
        Some(base.clone()),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED);
    let mut mutated = base;
    mutated["manifest"]["model_pin"] = json!("openai/gpt-5");
    let (st2, v2) = send(&h.app, "POST", "/v1/worker-cards", &h.key_a, Some(mutated)).await;
    assert_eq!(st2, StatusCode::CREATED);
    assert_eq!(v2["version_seq"], 2);
    assert_ne!(v2["card_digest"], v1["card_digest"]);
    assert_eq!(v2["trust_states_by_risk"]["read_only"], "manual");
}

#[tokio::test]
async fn test_3_single_source_of_truth_task_compilation_and_budget_enforcement() {
    let h = setup().await;
    let agent_id =
        register_agent_for_tenant(&h, &h.tenant_a, &h.key_a, "anthropic/claude-sonnet-4").await;

    let (st_c, card) = send(
        &h.app,
        "POST",
        "/v1/worker-cards",
        &h.key_a,
        Some(json!({
            "manifest": {
                "schema_version": "orbit.worker_card.v1",
                "slug": "scoped-coder",
                "display_name": "Scoped Coder",
                "harness_kind": "coding_agent",
                "model_pin": "anthropic/claude-sonnet-4",
                "max_budget_nano_usd": 100_000_000,
                "max_steps": 10,
                "sandbox_enforcement_policy": "allow_dev_fallback",
                "workspace_mounts": [{ "path_globs": ["src/*"], "access": "read_write" }],
                "verifier_policy_hash": "c".repeat(64)
            }
        })),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED, "card failed: {card}");
    let card_id = card["card_id"].as_str().unwrap().to_string();
    let card_digest = card["card_digest"].as_str().unwrap().to_string();

    let wf_id = Uuid::new_v4();
    let (st_ok, task) = send(
        &h.app,
        "POST",
        "/v1/tasks",
        &h.key_a,
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": format!("k-{}", Uuid::new_v4()),
            "input": { "prompt": "fix bug" },
            "worker_card_id": card_id,
            "expected_card_digest": card_digest,
        })),
    )
    .await;
    assert_eq!(st_ok, StatusCode::CREATED, "task submit failed: {task}");
    let task_id = TaskId::from_uuid(Uuid::parse_str(task["task_id"].as_str().unwrap()).unwrap());
    let stored = h.store.get_task(task_id).await.unwrap().unwrap();
    assert_eq!(
        stored.budget_limits.cost_nano_usd,
        Some(NanoUsd::new(100_000_000).unwrap())
    );

    let (st_b, err_b) = send(
        &h.app,
        "POST",
        "/v1/tasks",
        &h.key_a,
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": format!("k-{}", Uuid::new_v4()),
            "input": { "prompt": "overspend" },
            "worker_card_id": card_id,
            "budget_override": { "cost_nano_usd": 200_000_000 }
        })),
    )
    .await;
    assert_eq!(st_b, StatusCode::FORBIDDEN);
    assert_eq!(err_b["code"], "WORKER_CARD_POLICY_VIOLATION");

    let (st_cap, err_cap) = send(
        &h.app,
        "POST",
        "/v1/tasks",
        &h.key_a,
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": format!("k-{}", Uuid::new_v4()),
            "input": { "prompt": "escape" },
            "worker_card_id": card_id,
            "requested_capabilities": [{
                "grant_id": Uuid::new_v4(),
                "capability": Capability::fs_write("/docs/*", WildcardPolicy::Deny).unwrap(),
                "expires_at": (OffsetDateTime::now_utc() + Duration::days(1)).format(&time::format_description::well_known::Rfc3339).unwrap()
            }]
        })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::FORBIDDEN);
    assert_eq!(err_cap["code"], "WORKER_CARD_POLICY_VIOLATION");

    let events = h.store.list_events_for_task(task_id).await.unwrap();
    assert!(events
        .iter()
        .any(|e| e.kind == orbit_core::EventKind::WorkerCardCompiledToTask));
}

#[tokio::test]
async fn test_4_revocation_digest_mismatch_and_tenant_isolation() {
    let h = setup().await;
    let agent_id =
        register_agent_for_tenant(&h, &h.tenant_a, &h.key_a, "anthropic/claude-sonnet-4").await;
    let (_, card) = send(
        &h.app,
        "POST",
        "/v1/worker-cards",
        &h.key_a,
        Some(json!({
            "manifest": {
                "schema_version": "orbit.worker_card.v1",
                "slug": "rev-worker",
                "display_name": "Rev Worker",
                "harness_kind": "coding_agent",
                "model_pin": "anthropic/claude-sonnet-4",
                "max_budget_nano_usd": 100_000_000,
                "max_steps": 10,
                "sandbox_enforcement_policy": "allow_dev_fallback",
                "workspace_mounts": [{ "path_globs": ["src/*"], "access": "read_write" }],
                "verifier_policy_hash": "d".repeat(64)
            }
        })),
    )
    .await;
    let card_id = card["card_id"].as_str().unwrap().to_string();

    let (st_mm, err_mm) = send(
        &h.app,
        "POST",
        "/v1/tasks",
        &h.key_a,
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": format!("k-{}", Uuid::new_v4()),
            "input": {},
            "worker_card_id": card_id,
            "expected_card_digest": "0".repeat(64),
        })),
    )
    .await;
    assert_eq!(st_mm, StatusCode::CONFLICT);
    assert_eq!(err_mm["code"], "WORKER_CARD_DIGEST_MISMATCH");

    let (st_tb, _) = send(
        &h.app,
        "GET",
        &format!("/v1/worker-cards/{card_id}"),
        &h.key_b,
        None,
    )
    .await;
    assert_eq!(st_tb, StatusCode::NOT_FOUND);

    let (st_rev, rev) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/revoke"),
        &h.key_a,
        Some(json!({ "reason": "security incident" })),
    )
    .await;
    assert_eq!(st_rev, StatusCode::OK);
    assert_eq!(rev["status"], "revoked");
    assert_eq!(rev["trust_states_by_risk"]["read_only"], "quarantined");

    let (st_use, err_use) = send(
        &h.app,
        "POST",
        "/v1/tasks",
        &h.key_a,
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": format!("k-{}", Uuid::new_v4()),
            "input": {},
            "worker_card_id": card_id,
        })),
    )
    .await;
    assert_eq!(st_use, StatusCode::FORBIDDEN);
    assert_eq!(err_use["code"], "WORKER_CARD_REVOKED");

    let _ = (
        ContentDigest::new("0".repeat(64)),
        WorkerCardId::from_uuid(Uuid::nil()),
    );
}

#[tokio::test]
async fn test_5_a2a_agent_card_export() {
    let h = setup().await;
    let (_, card) = send(
        &h.app,
        "POST",
        "/v1/worker-cards",
        &h.key_a,
        Some(json!({
            "manifest": {
                "schema_version": "orbit.worker_card.v1",
                "slug": "a2a-worker",
                "display_name": "A2A Worker",
                "harness_kind": "mcp_agent",
                "model_pin": "anthropic/claude-sonnet-4",
                "max_budget_nano_usd": 100_000_000,
                "max_steps": 10,
                "sandbox_enforcement_policy": "allow_dev_fallback",
                "verifier_policy_hash": "e".repeat(64)
            }
        })),
    )
    .await;
    let card_id = card["card_id"].as_str().unwrap();
    let card_digest = card["card_digest"].as_str().unwrap();

    let (st, doc) = send(
        &h.app,
        "GET",
        &format!("/v1/worker-cards/{card_id}/a2a-card"),
        &h.key_a,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "a2a export failed: {doc}");
    assert_eq!(doc["orbit_card_digest"], card_digest);
    assert_eq!(doc["orbit_schema_version"], "orbit.worker_card.v1");
    let raw = doc.to_string().to_ascii_lowercase();
    assert!(!raw.contains("orb_key_"));
    assert!(!raw.contains("secret"));

    // MED-4: A2A URL must NOT reflect arbitrary caller Host header
    let resp_host = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/worker-cards/{card_id}/a2a-card"))
                .header("authorization", format!("Bearer {}", h.key_a))
                .header("host", "evil.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_host.status(), StatusCode::OK);
    let host_bytes = resp_host.into_body().collect().await.unwrap().to_bytes();
    let host_doc: Value = serde_json::from_slice(&host_bytes).unwrap();
    assert!(!host_doc["url"]
        .as_str()
        .unwrap()
        .contains("evil.example.com"));
}

#[tokio::test]
async fn test_6_yaml_duplicate_keys_anchors_and_max_steps_enforced() {
    let h = setup().await;

    // MED-2: Duplicate key in YAML must fail with 400
    let dup_yaml = format!(
        "schema_version: orbit.worker_card.v1\nslug: dup-card\ndisplay_name: Dup\nharness_kind: coding_agent\nmodel_pin: openai/gpt-4o\nmodel_pin: anthropic/claude-sonnet-4\nmax_budget_nano_usd: 1000\nmax_steps: 3\nverifier_policy_hash: {}\n",
        "a".repeat(64)
    );
    let (st_dup, _) = send(
        &h.app,
        "POST",
        "/v1/worker-cards/validate",
        &h.key_a,
        Some(json!({ "manifest_yaml": dup_yaml })),
    )
    .await;
    assert_eq!(
        st_dup,
        StatusCode::BAD_REQUEST,
        "duplicate YAML key must fail"
    );

    // MED-2: Anchor/alias in YAML must fail with 400
    let anchor_yaml = format!(
        "schema_version: orbit.worker_card.v1\nslug: anc-card\ndisplay_name: &d Anchor\nharness_kind: *d\nmodel_pin: openai/gpt-4o\nmax_budget_nano_usd: 1000\nmax_steps: 3\nverifier_policy_hash: {}\n",
        "a".repeat(64)
    );
    let (st_anc, _) = send(
        &h.app,
        "POST",
        "/v1/worker-cards/validate",
        &h.key_a,
        Some(json!({ "manifest_yaml": anchor_yaml })),
    )
    .await;
    assert_eq!(
        st_anc,
        StatusCode::BAD_REQUEST,
        "YAML anchor/alias must fail"
    );

    // HIGH-6: max_steps enforced on POST /v1/tasks
    let (st_c, card) = send(
        &h.app,
        "POST",
        "/v1/worker-cards",
        &h.key_a,
        Some(json!({
            "manifest": {
                "schema_version": "orbit.worker_card.v1",
                "slug": "max-steps-worker",
                "display_name": "Max Steps",
                "harness_kind": "coding_agent",
                "model_pin": "anthropic/claude-sonnet-4",
                "max_budget_nano_usd": 100_000_000,
                "max_steps": 4,
                "sandbox_enforcement_policy": "allow_dev_fallback",
                "verifier_policy_hash": "b".repeat(64)
            }
        })),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED);
    let card_id = card["card_id"].as_str().unwrap();

    let agent_id = Uuid::new_v4();
    let exp = (OffsetDateTime::now_utc() + time::Duration::days(10))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let (st_ag, _) = send(
        &h.app,
        "POST",
        "/v1/agents",
        &h.key_a,
        Some(json!({
            "agent_id": agent_id,
            "version": "1.0.0",
            "name": "ms-agent",
            "runtime": "python",
            "entrypoint": "main.py",
            "checkpoint_schema_version": 1,
            "capability_ceiling": [
                { "grant_id": Uuid::new_v4(), "capability": Capability::llm("anthropic/claude-sonnet-4", WildcardPolicy::Deny).unwrap(), "expires_at": exp }
            ],
            "default_budget": { "cost_nano_usd": 1_000_000_000 }
        })),
    )
    .await;
    assert_eq!(st_ag, StatusCode::CREATED);
    let _ = h
        .store
        .set_agent_tenant(
            orbit_core::AgentId::from_uuid(agent_id),
            "1.0.0",
            &h.tenant_a,
        )
        .await;

    let wf_id = Uuid::new_v4();
    let (st_over, err_over) = send(
        &h.app,
        "POST",
        "/v1/tasks",
        &h.key_a,
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": format!("ms-over-{}", Uuid::new_v4().simple()),
            "worker_card_id": card_id,
            "budget_override": { "model_calls": 10 },
            "input": {}
        })),
    )
    .await;
    assert_eq!(st_over, StatusCode::FORBIDDEN, "expected 403: {err_over}");
    assert_eq!(err_over["code"], "WORKER_CARD_POLICY_VIOLATION");

    // Default task inherits max_steps=4 as model_calls & tool_calls ceilings
    let (st_ok, task_ok) = send(
        &h.app,
        "POST",
        "/v1/tasks",
        &h.key_a,
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": format!("ms-ok-{}", Uuid::new_v4().simple()),
            "worker_card_id": card_id,
            "input": {}
        })),
    )
    .await;
    assert_eq!(st_ok, StatusCode::CREATED, "task ok failed: {task_ok}");
    let tid = orbit_core::TaskId::from_uuid(
        Uuid::parse_str(task_ok["task_id"].as_str().unwrap()).unwrap(),
    );
    let stored = h.store.get_task(tid).await.unwrap().unwrap();
    assert_eq!(stored.budget_limits.model_calls, Some(4));
    assert_eq!(stored.budget_limits.tool_calls, Some(4));
    let events = h.store.list_events_for_task(tid).await.unwrap();
    let ev = events
        .iter()
        .find(|e| e.kind == orbit_core::EventKind::WorkerCardCompiledToTask)
        .expect("WorkerCardCompiledToTask event must be emitted");
    let detail: Value = serde_json::from_str(&ev.detail_json).unwrap();
    assert_eq!(detail["max_steps"], 4);
}
