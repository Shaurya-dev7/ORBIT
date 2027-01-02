//! End-to-end tests for Feature 2 Phase F2.3: Earned Automation Gates,
//! Two-Stage Governance, Zero-Tolerance Auto-Demotion, and Policy-Guarded Scheduler.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OpsRuntimeState};
use orbit_core::{
    decode_receipt_payload_unverified, sha256_hex, ActionOutcomeRecord, AttemptEpoch, Capability,
    ContentDigest, EffectReversibilityClass, ExecutionMode, ReceiptId, Role,
    RunReceiptUnsignedInput, SandboxEnforcementTier, TaskId, TenantId, WildcardPolicy,
    WorkerIdentityBinding, WorkflowId,
};
use orbit_signer::{LocalDevSigner, ReceiptSigner};
use orbit_state::{
    ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SaveRunReceiptParams, SqliteStore,
    StateStore,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

struct Harness {
    app: Router,
    store: Arc<dyn StateStore>,
    key_op: String,
    tenant: TenantId,
    _dir: tempfile::TempDir,
}

async fn setup() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("orbit_ea.db");
    let art_dir = dir.path().join("artifacts");
    std::fs::create_dir_all(&art_dir).unwrap();

    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(&art_dir));
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let now = OffsetDateTime::now_utc();
    let tenant = TenantId::new("ea-alpha").unwrap();
    store
        .create_tenant(&orbit_core::TenantRecord {
            tenant_id: tenant.clone(),
            display_name: "ea-alpha".to_string(),
            status: orbit_core::TenantStatus::Active,
            quota: orbit_core::TenantQuota::default(),
            created_at: now,
        })
        .await
        .unwrap();

    let key_op = format!("orb_key_{}", Uuid::new_v4().simple());
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tenant.clone(),
            name: "operator".to_string(),
            project_id: None,
            key_prefix: key_op[..12].to_string(),
            key_suffix: None,
            key_hash_sha256: sha256_hex(key_op.as_bytes()),
            encrypted_secret_blob: None,
            roles: vec![Role::Admin],
            expires_at: Some(now + Duration::days(30)),
            created_at: now,
        })
        .await
        .unwrap();

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let cfg = SupervisorConfig::new(std::path::PathBuf::from("orbit_mock_worker"), ipc_addr);
    let sup = Arc::new(Supervisor::new(Arc::clone(&store), cfg));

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
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            ..AuthConfig::default()
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::new(OpsRuntimeState::default()),
    });

    Harness {
        app,
        store,
        key_op,
        tenant,
        _dir: dir,
    }
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        b = b.header(k, v);
    }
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

async fn register_card_and_task(h: &Harness, slug: &str) -> (String, String, TaskId, Uuid) {
    let auth = format!("Bearer {}", h.key_op);
    let now = OffsetDateTime::now_utc();
    let exp = (now + Duration::days(30))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();

    let (st_c, card) = send(
        &h.app,
        "POST",
        "/v1/worker-cards",
        &[("authorization", &auth)],
        Some(json!({
            "manifest": {
                "schema_version": "orbit.worker_card.v1",
                "slug": slug,
                "display_name": "EA Worker",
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
    assert_eq!(st_c, StatusCode::CREATED, "card failed: {card}");
    let card_id = card["card_id"].as_str().unwrap().to_string();
    let card_digest = card["card_digest"].as_str().unwrap().to_string();

    let agent_id = Uuid::new_v4();
    let (st_a, ab) = send(
        &h.app,
        "POST",
        "/v1/agents",
        &[("authorization", &auth)],
        Some(json!({
            "agent_id": agent_id,
            "version": "1.0.0",
            "name": "ea-agent",
            "runtime": "python",
            "entrypoint": "main.py",
            "checkpoint_schema_version": 1,
            "capability_ceiling": [
                { "grant_id": Uuid::new_v4(), "capability": Capability::llm("anthropic/claude-sonnet-4", WildcardPolicy::Deny).unwrap(), "expires_at": exp },
                { "grant_id": Uuid::new_v4(), "capability": Capability::fs_read("/src/*", WildcardPolicy::Deny).unwrap(), "expires_at": exp },
                { "grant_id": Uuid::new_v4(), "capability": Capability::fs_write("/src/*", WildcardPolicy::Deny).unwrap(), "expires_at": exp }
            ],
            "default_budget": { "cost_nano_usd": 1_000_000_000 }
        })),
    )
    .await;
    assert_eq!(st_a, StatusCode::CREATED, "agent failed: {ab}");
    let _ = h
        .store
        .set_agent_tenant(orbit_core::AgentId::from_uuid(agent_id), "1.0.0", &h.tenant)
        .await;

    let wf_id = Uuid::new_v4();
    let (st_t, task) = send(
        &h.app,
        "POST",
        "/v1/tasks",
        &[("authorization", &auth)],
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": format!("k-{}", Uuid::new_v4()),
            "input": {},
            "worker_card_id": card_id,
            "expected_card_digest": card_digest,
        })),
    )
    .await;
    assert_eq!(st_t, StatusCode::CREATED, "task failed: {task}");
    let task_id = TaskId::from_uuid(Uuid::parse_str(task["task_id"].as_str().unwrap()).unwrap());
    (card_id, card_digest, task_id, wf_id)
}

async fn mint_clean_receipts(h: &Harness, task_id: TaskId, wf_id: Uuid, count: usize) {
    let signer = LocalDevSigner::new_ephemeral().unwrap();
    for k in signer.list_public_keys().await.unwrap() {
        h.store
            .upsert_receipt_signing_key(&h.tenant, &k)
            .await
            .unwrap();
    }
    let now = OffsetDateTime::now_utc();
    for i in 0..count {
        let receipt_id = ReceiptId::from_uuid(Uuid::new_v4());
        let unsigned = RunReceiptUnsignedInput {
            receipt_id,
            worker: WorkerIdentityBinding {
                tenant_id: h.tenant.clone(),
                project_id: None,
                workflow_id: Some(WorkflowId::from_uuid(wf_id)),
                task_id,
                attempt_epoch: AttemptEpoch::new(0),
                worker_id: "worker-ea".to_string(),
                worker_pool_id: None,
                worker_attestation_sha256: ContentDigest::new(sha256_hex(b"att")).unwrap(),
                sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
            },
            workspace_proof: None,
            tool_calls: vec![],
            verifier_verdicts: vec![],
            effect_counts: BTreeMap::new(),
            action_outcomes: vec![ActionOutcomeRecord {
                action_class: "workspace.commit".to_string(),
                reversibility_class: EffectReversibilityClass::LocalWorkspace,
                verification_status: "passed".to_string(),
                conflict_status: "clean".to_string(),
                human_override: None,
            }],
            pre_redaction_payload_sha256: ContentDigest::new(sha256_hex(b"pre")).unwrap(),
            redacted: false,
            started_at: now + Duration::milliseconds(i as i64),
            completed_at: now + Duration::milliseconds(i as i64 + 1),
        };
        let env = signer.sign_receipt_payload(unsigned).await.unwrap();
        let payload = decode_receipt_payload_unverified(&env).unwrap();
        h.store
            .save_run_receipt_atomic(SaveRunReceiptParams {
                tenant_id: h.tenant.clone(),
                workflow_id: WorkflowId::from_uuid(wf_id),
                execution_mode: ExecutionMode::Live,
                envelope: env,
                payload,
                now: now + Duration::milliseconds(i as i64),
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn test_1_stage_a_human_gated_promotion_and_hard_cap() {
    let h = setup().await;
    let (card_id, _, _, _) = register_card_and_task(&h, "ea-stage-a").await;
    let auth = format!("Bearer {}", h.key_op);

    // Worker token cannot request promotion
    let (st_w, err_w) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/promotions"),
        &[
            ("authorization", &auth),
            ("x-orbit-task-token", "orb_wt_worker123456"),
        ],
        Some(json!({ "action_risk_class": "reversible_narrow", "target_tier": "assisted" })),
    )
    .await;
    assert_eq!(st_w, StatusCode::FORBIDDEN);
    assert_eq!(err_w["code"], "AUTONOMY_HUMAN_APPROVAL_REQUIRED");

    // Hard cap: IrreversibleWide can NEVER promote to Scheduled
    let (st_hc, err_hc) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/promotions"),
        &[("authorization", &auth)],
        Some(json!({ "action_risk_class": "irreversible_wide", "target_tier": "scheduled" })),
    )
    .await;
    assert_eq!(st_hc, StatusCode::FORBIDDEN);
    assert_eq!(err_hc["code"], "AUTONOMY_HARD_CAP_VIOLATION");

    // Request Manual -> Assisted (card stays Manual until human approves)
    let (st_p1, p1) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/promotions"),
        &[("authorization", &auth)],
        Some(json!({ "action_risk_class": "reversible_narrow", "target_tier": "assisted" })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::CREATED, "p1 failed: {p1}");
    let p1_id = p1["request_id"].as_str().unwrap();

    let (_, c_mid) = send(
        &h.app,
        "GET",
        &format!("/v1/worker-cards/{card_id}"),
        &[("authorization", &auth)],
        None,
    )
    .await;
    assert_eq!(c_mid["trust_states_by_risk"]["reversible_narrow"], "manual");

    let (st_d1, d1) = send(
        &h.app,
        "POST",
        &format!("/v1/autonomy/promotions/{p1_id}/decide"),
        &[("authorization", &auth)],
        Some(json!({ "approve": true, "note": "looks good" })),
    )
    .await;
    assert_eq!(st_d1, StatusCode::OK, "d1 failed: {d1}");
    assert_eq!(d1["status"], "approved");

    let (_, c_after) = send(
        &h.app,
        "GET",
        &format!("/v1/worker-cards/{card_id}"),
        &[("authorization", &auth)],
        None,
    )
    .await;
    assert_eq!(
        c_after["trust_states_by_risk"]["reversible_narrow"],
        "assisted"
    );
}

#[tokio::test]
async fn test_2_stage_b_baseline_evidence_gate_and_wilson_lcb() {
    let h = setup().await;
    let (card_id, _, task_id, wf_id) = register_card_and_task(&h, "ea-stage-b").await;
    let auth = format!("Bearer {}", h.key_op);

    // Mint only 5 clean receipts (< min_baseline = 30)
    mint_clean_receipts(&h, task_id, wf_id, 5).await;

    let (st_low, err_low) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/promotions"),
        &[("authorization", &auth)],
        Some(json!({
            "action_risk_class": "reversible_narrow",
            "target_tier": "assisted",
            "statistical_governance_enabled": true,
            "min_baseline_evidence_count": 30
        })),
    )
    .await;
    assert_eq!(st_low, StatusCode::CONFLICT, "expected 409: {err_low}");
    assert_eq!(err_low["code"], "AUTONOMY_BASELINE_INSUFFICIENT");

    // Mint 25 more clean receipts (total = 30)
    mint_clean_receipts(&h, task_id, wf_id, 25).await;
    let (st_ok, ok) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/promotions"),
        &[("authorization", &auth)],
        Some(json!({
            "action_risk_class": "reversible_narrow",
            "target_tier": "assisted",
            "statistical_governance_enabled": true,
            "min_baseline_evidence_count": 30
        })),
    )
    .await;
    assert_eq!(st_ok, StatusCode::CREATED, "expected 201: {ok}");
    assert_eq!(ok["stage"], "stage_b_statistical");
    let lcb = ok["eligibility_snapshot"]["wilson_lcb_95"]
        .as_f64()
        .unwrap();
    assert!(lcb > 0.85, "lcb={lcb}");
    assert_eq!(ok["eligibility_snapshot"]["requires_human_approval"], true);
}

#[tokio::test]
async fn test_3_zero_tolerance_auto_demotion_and_window_reset() {
    let h = setup().await;
    let (card_id, _, task_id, wf_id) = register_card_and_task(&h, "ea-demote").await;
    let auth = format!("Bearer {}", h.key_op);
    mint_clean_receipts(&h, task_id, wf_id, 30).await;

    // Trigger zero-tolerance security fault -> instant Quarantine + window reset
    let (st_dr, dr) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/evaluate-drift"),
        &[("authorization", &auth)],
        Some(json!({
            "action_risk_class": "reversible_narrow",
            "inject_security_fault_reason": "tamper detected"
        })),
    )
    .await;
    assert_eq!(st_dr, StatusCode::OK, "drift failed: {dr}");
    assert_eq!(dr["demoted"], true);
    assert_eq!(dr["new_trust_tier"], "quarantined");
    assert!(dr["evidence_window_reset_at"].is_string());

    // Audit log captured demotion
    let (_, log) = send(
        &h.app,
        "GET",
        &format!("/v1/worker-cards/{card_id}/audit-log"),
        &[("authorization", &auth)],
        None,
    )
    .await;
    assert_eq!(log["entries"][0]["trigger_kind"], "zero_tolerance_fault");
}

#[tokio::test]
async fn test_4_policy_guarded_schedule_and_audit_probe() {
    let h = setup().await;
    let (card_id, _, _, _) = register_card_and_task(&h, "ea-sched").await;
    let auth = format!("Bearer {}", h.key_op);

    // Promote Manual -> Assisted -> Scheduled
    for target in ["assisted", "scheduled"] {
        let (_, p) = send(
            &h.app,
            "POST",
            &format!("/v1/worker-cards/{card_id}/promotions"),
            &[("authorization", &auth)],
            Some(json!({ "action_risk_class": "reversible_narrow", "target_tier": target })),
        )
        .await;
        let pid = p["request_id"].as_str().unwrap();
        let (st, _) = send(
            &h.app,
            "POST",
            &format!("/v1/autonomy/promotions/{pid}/decide"),
            &[("authorization", &auth)],
            Some(json!({ "approve": true, "note": "ok" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // Create schedule pinned to card digest with 10% (1000 bps) audit probe
    let (st_s, s) = send(
        &h.app,
        "POST",
        "/v1/schedules",
        &[("authorization", &auth)],
        Some(json!({
            "card_id": card_id,
            "action_risk_class": "reversible_narrow",
            "interval_seconds": 60,
            "input": { "job": "sync" },
            "audit_probe_bps": 1000
        })),
    )
    .await;
    assert_eq!(st_s, StatusCode::CREATED, "sched failed: {s}");
    let sid = s["schedule_id"].as_str().unwrap();

    // Trigger 40 times -> all dispatch, at least 1 deterministic audit probe
    let mut probes = 0usize;
    for _ in 0..40 {
        let (st_tr, tr) = send(
            &h.app,
            "POST",
            &format!("/v1/schedules/{sid}/trigger"),
            &[("authorization", &auth)],
            None,
        )
        .await;
        assert_eq!(st_tr, StatusCode::OK, "trigger failed: {tr}");
        assert_eq!(tr["dispatched"], true);
        let tid_str = tr["task_id"]
            .as_str()
            .expect("HIGH-5: schedule must return real task_id");
        let tid = TaskId::from_uuid(Uuid::parse_str(tid_str).unwrap());
        let stored_task = h
            .store
            .get_task(tid)
            .await
            .unwrap()
            .expect("HIGH-5: dispatched task must exist in store");
        // CodeRabbit #29: scheduled task MUST be admitted to Queued (not stuck in Created)
        assert_eq!(stored_task.record.state, orbit_core::TaskState::Queued);
        assert_eq!(
            h.store.get_task_tenant(tid).await.unwrap().as_ref(),
            Some(&h.tenant)
        );
        if tr["audit_probe"] == true {
            probes += 1;
            // HIGH-5: audit_probe task MUST fail Gatekeeper without explicit human approval
            let (st_ap, err_ap) = send(
                &h.app,
                "POST",
                "/v1/gatekeeper/evaluate",
                &[("authorization", &auth)],
                Some(json!({
                    "task_id": tid_str,
                    "attempt_epoch": 0,
                    "worker_card_id": card_id,
                    "tool_id": "noop",
                    "action_class": "read",
                    "target_digest": "c".repeat(64),
                    "action_risk_class": "reversible_narrow",
                    "approve_as_human": false
                })),
            )
            .await;
            assert_eq!(
                st_ap,
                StatusCode::FORBIDDEN,
                "audit probe must require human approval"
            );
            assert_eq!(err_ap["code"], "GATEKEEPER_APPROVAL_REQUIRED");
        }
    }
    assert!(probes >= 1, "expected >=1 audit probe in 40 runs");

    // Revoke card -> schedule trigger blocked fail-closed
    let (st_rev, _) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/revoke"),
        &[("authorization", &auth)],
        Some(json!({ "reason": "stop" })),
    )
    .await;
    assert_eq!(st_rev, StatusCode::OK);

    let (st_blk, blk) = send(
        &h.app,
        "POST",
        &format!("/v1/schedules/{sid}/trigger"),
        &[("authorization", &auth)],
        None,
    )
    .await;
    assert_eq!(st_blk, StatusCode::FORBIDDEN);
    assert_eq!(blk["dispatched"], false);
    assert_eq!(blk["blocked_code"], "WORKER_CARD_REVOKED");
}

#[tokio::test]
async fn test_5_stale_promotion_blocked_cross_risk_isolation_and_quarantine_preserved() {
    let h = setup().await;
    let (card_id, _card_digest, task_id, wf_id) =
        register_card_and_task(&h, "ea-audit-guards").await;
    let auth = format!("Bearer {}", h.key_op);

    // CodeRabbit #15: open a pending promotion, then quarantine card -> approving stale request MUST fail
    let (st_req, req_body) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/promotions"),
        &[("authorization", &auth)],
        Some(json!({ "action_risk_class": "reversible_narrow", "target_tier": "assisted" })),
    )
    .await;
    assert_eq!(st_req, StatusCode::CREATED);
    let req_id = req_body["request_id"].as_str().unwrap();

    let (st_q, q_body) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/evaluate-drift"),
        &[("authorization", &auth)],
        Some(json!({
            "action_risk_class": "reversible_narrow",
            "inject_security_fault_reason": "tamper event"
        })),
    )
    .await;
    assert_eq!(st_q, StatusCode::OK);
    assert_eq!(q_body["new_trust_tier"], "quarantined");

    let (st_stale, _) = send(
        &h.app,
        "POST",
        &format!("/v1/autonomy/promotions/{req_id}/decide"),
        &[("authorization", &auth)],
        Some(json!({ "approve": true, "note": "stale approve" })),
    )
    .await;
    assert_eq!(
        st_stale,
        StatusCode::FORBIDDEN,
        "stale promotion after quarantine MUST fail"
    );

    // CodeRabbit #26: subsequent drift evaluation with ordinary failure MUST preserve Quarantined
    let (st_q2, q2_body) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/evaluate-drift"),
        &[("authorization", &auth)],
        Some(json!({ "action_risk_class": "reversible_narrow" })),
    )
    .await;
    assert_eq!(st_q2, StatusCode::OK);
    assert_eq!(q2_body["new_trust_tier"], "quarantined");

    // CodeRabbit #25: 30 LocalWorkspace/ReversibleNarrow outcomes MUST NOT qualify IrreversibleNarrow
    mint_clean_receipts(&h, task_id, wf_id, 30).await;
    let (st_xr, err_xr) = send(
        &h.app,
        "POST",
        &format!("/v1/worker-cards/{card_id}/promotions"),
        &[("authorization", &auth)],
        Some(json!({
            "action_risk_class": "irreversible_narrow",
            "target_tier": "assisted",
            "statistical_governance_enabled": true,
            "min_baseline_evidence_count": 30
        })),
    )
    .await;
    assert_eq!(st_xr, StatusCode::CONFLICT, "expected 409: {err_xr}");
    assert_eq!(err_xr["code"], "AUTONOMY_BASELINE_INSUFFICIENT");
}
