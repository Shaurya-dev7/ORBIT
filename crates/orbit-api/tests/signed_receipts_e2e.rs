//! End-to-end verification suite for Feature 1 Phase F1.2:
//! - Test 1: Isolated `orbit-signer` OS process end-to-end (`isolated_process`, `VERIFIED`, `action_outcomes`)
//! - Test 2: Direct DB 1-byte tamper & worker-identity forgery detection
//! - Test 3: Key rotation (`VerifiedHistoricalKey`) & revocation (`KeyRevoked`)
//! - Test 4: PII redaction preserves `pre_redaction_payload_sha256` & receipt validity
//! - Test 5: 100% offline CLI verification (`orbit receipts verify <file> --keyring <file>`)

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{
    sha256_hex, AgentId, BudgetLimits, Capability, CapabilityGrant, ContentDigest,
    EffectReversibilityClass, GrantId, IdempotencyKey, ReceiptVerificationStatus,
    SandboxEnforcementTier, SignerTrustTier, SigningKeyStatus, TaskId, TaskTransitionTrigger,
    WildcardPolicy, WorkflowId,
};
use orbit_protocol::{
    ActionOutcomeEvidenceListResponse, MintReceiptRequest, ReceiptKeyringResponse,
    RegisterAgentRequest, RotateSigningKeyResponse, RunReceiptResponse, VerifyReceiptRequest,
    VerifyReceiptResponse,
};
use orbit_signer::{default_signer_endpoint, IsolatedSocketSigner, ReceiptSigner};
use orbit_state::{LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type HttpClient = Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>;

fn find_workspace_bin(base: &str) -> PathBuf {
    let name = if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    };
    let cur = std::env::current_exe().unwrap();
    for ancestor in cur.ancestors() {
        let candidate = ancestor.join(&name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
        .join(name)
}

async fn http_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    client: &HttpClient,
    method: Method,
    url: &str,
    body: Option<&Req>,
) -> (StatusCode, Resp) {
    let mut builder = Request::builder().method(method).uri(url);
    let payload = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(serde_json::to_vec(b).unwrap()))
    } else {
        Full::new(Bytes::new())
    };
    let resp = client
        .request(builder.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "valid JSON (status={status}): {e}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

struct TestHarness {
    dir: TempDir,
    db_path: PathBuf,
    store: Arc<dyn StateStore>,
    client: HttpClient,
    base_url: String,
    ops: Arc<orbit_api::OpsRuntimeState>,
    shutdown: CancellationToken,
    srv: tokio::task::JoinHandle<()>,
}

async fn spawn_server() -> TestHarness {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("orbit.db");
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let cfg = SupervisorConfig::new(find_workspace_bin("orbit_mock_worker"), ipc_addr);
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let ops = Arc::new(orbit_api::OpsRuntimeState::default());

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: orbit_api::AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::clone(&ops),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let srv_shut = shutdown.clone();
    let srv = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { srv_shut.cancelled().await })
            .await
            .unwrap();
    });
    TestHarness {
        dir,
        db_path,
        store,
        client: Client::builder(TokioExecutor::new()).build_http(),
        base_url: format!("http://{addr}"),
        ops,
        shutdown,
        srv,
    }
}

async fn create_task(h: &TestHarness) -> TaskId {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let req = RegisterAgentRequest {
        agent_id,
        name: "receipt-agent".to_string(),
        version: "1.0.0".to_string(),
        runtime: "python".to_string(),
        entrypoint: "agent.py".to_string(),
        capability_ceiling: vec![orbit_protocol::CapabilityGrantDto {
            grant_id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::fs_write("/src/*", WildcardPolicy::Deny).unwrap(),
            expires_at: now + TimeDuration::hours(2),
            bound_params: Default::default(),
        }],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: "F1.2 agent".to_string(),
        skills: vec![],
        input_schema: None,
        output_schema: None,
    };
    let (st, _): (StatusCode, orbit_protocol::AgentResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/agents", h.base_url),
        Some(&req),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    h.store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let mut caps = orbit_core::CapabilitySet::new();
    caps.insert(CapabilityGrant::new(
        GrantId::from_uuid(Uuid::new_v4()),
        Capability::fs_write("/src/*", WildcardPolicy::Deny).unwrap(),
        now + TimeDuration::hours(1),
    ))
    .unwrap();
    h.store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("rcpt-{task_id}")).unwrap(),
            request_digest: ContentDigest::new(sha256_hex(b"req")).unwrap(),
            input_json: serde_json::json!({}),
            requested_caps: caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    h.store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    h.store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    task_id
}

#[tokio::test]
async fn test_1_isolated_signer_e2e_and_outcome_evidence() {
    let h = spawn_server().await;
    let endpoint = default_signer_endpoint(Uuid::new_v4());
    let keystore = h.dir.path().join("signer-keys.json");
    let mut child = Command::new(find_workspace_bin("orbit-signer"))
        .args(["--endpoint", &endpoint, "--keystore"])
        .arg(&keystore)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn orbit-signer");

    let signer = Arc::new(IsolatedSocketSigner::new(&endpoint));
    let mut ready = false;
    for _ in 0..60 {
        if signer.active_key().await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "orbit-signer did not become ready");
    h.ops.set_receipt_signer(signer.clone());

    let task_id = create_task(&h).await;
    let mint_req = MintReceiptRequest {
        worker_id: Some("worker-iso-99".to_string()),
        sandbox_enforcement_tier: Some(SandboxEnforcementTier::OsEnforcedOci),
        action_outcomes: vec![orbit_core::ActionOutcomeRecord {
            action_class: "workspace.commit".to_string(),
            reversibility_class: EffectReversibilityClass::LocalWorkspace,
            verification_status: "passed".to_string(),
            conflict_status: "clean".to_string(),
            human_override: None,
        }],
        ..Default::default()
    };
    let (st, minted): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        Some(&mint_req),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(minted.signer_trust_tier, SignerTrustTier::IsolatedProcess);
    assert_eq!(minted.signer_seq, 1);

    let (st, verified): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, minted.receipt_id),
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(verified.result.valid);
    assert_eq!(verified.result.status, ReceiptVerificationStatus::Verified);

    let (st, ev): (StatusCode, ActionOutcomeEvidenceListResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!(
            "{}/v1/evidence/action-outcomes?action_class=workspace.commit",
            h.base_url
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ev.evidence.len(), 1);
    assert_eq!(ev.evidence[0].verification_status, "passed");

    signer.shutdown_daemon().await.unwrap();
    let _ = child.wait().await;
    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn test_2_tamper_and_worker_identity_forgery_catch() {
    let h = spawn_server().await;
    let task_id = create_task(&h).await;
    let (st, minted): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        Some(&MintReceiptRequest {
            worker_id: Some("worker-real".to_string()),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Mismatched worker identity fails WORKER_IDENTITY_MISMATCH
    let mut bad_worker = minted.payload.worker.clone();
    bad_worker.worker_id = "worker-forged".to_string();
    let (st, mismatch): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, minted.receipt_id),
        Some(&VerifyReceiptRequest {
            expected_worker: Some(bad_worker),
            strict_reject_revoked: true,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!mismatch.result.valid);
    assert_eq!(
        mismatch.result.status,
        ReceiptVerificationStatus::WorkerIdentityMismatch
    );

    // Direct SQLite tamper of run_receipts.payload_json fails TAMPERED_PAYLOAD
    let pool = sqlx::SqlitePool::connect(&format!("sqlite:{}", h.db_path.display()))
        .await
        .unwrap();
    sqlx::query("UPDATE run_receipts SET payload_json = ?1 WHERE receipt_id = ?2")
        .bind(minted.payload_json_tampered())
        .bind(minted.receipt_id.to_string())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let (st, tampered): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, minted.receipt_id),
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!tampered.result.valid);
    assert_eq!(
        tampered.result.status,
        ReceiptVerificationStatus::TamperedPayload
    );

    h.shutdown.cancel();
    let _ = h.srv.await;
}

trait TamperExt {
    fn payload_json_tampered(&self) -> String;
}
impl TamperExt for RunReceiptResponse {
    fn payload_json_tampered(&self) -> String {
        let mut p = self.payload.clone();
        p.signer_seq = p.signer_seq.saturating_add(99);
        serde_json::to_string(&p).unwrap()
    }
}

#[tokio::test]
async fn test_3_key_rotation_and_revocation() {
    let h = spawn_server().await;
    let task_id = create_task(&h).await;

    let (_, r1): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        Some(&MintReceiptRequest::default()),
    )
    .await;

    let (st, rot): (StatusCode, RotateSigningKeyResponse) = http_json::<(), _>(
        &h.client,
        Method::POST,
        &format!("{}/v1/keys/receipts/rotate", h.base_url),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(rot.active_key.kid, r1.signer_kid);

    let (_, r2): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        Some(&MintReceiptRequest::default()),
    )
    .await;
    assert_eq!(r2.signer_kid, rot.active_key.kid);

    let (_, v1): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, r1.receipt_id),
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert!(v1.result.valid);
    assert_eq!(
        v1.result.status,
        ReceiptVerificationStatus::VerifiedHistoricalKey
    );

    let (_, v2): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, r2.receipt_id),
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert!(v2.result.valid);
    assert_eq!(v2.result.status, ReceiptVerificationStatus::Verified);

    // Revoke kid_1 -> strict verification fails with KeyRevoked
    let (st, rev_key): (StatusCode, orbit_core::SigningKeyRecord) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/keys/receipts/{}/revoke", h.base_url, r1.signer_kid),
        Some(&orbit_protocol::RevokeSigningKeyRequest {
            reason: "retired".to_string(),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rev_key.status, SigningKeyStatus::Revoked);

    let (_, v1_strict): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, r1.receipt_id),
        Some(&VerifyReceiptRequest {
            expected_worker: None,
            strict_reject_revoked: true,
        }),
    )
    .await;
    assert!(!v1_strict.result.valid);
    assert!(matches!(
        v1_strict.result.status,
        ReceiptVerificationStatus::KeyRevoked { .. }
    ));

    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn test_4_pii_redaction_preserves_receipt_validity() {
    let h = spawn_server().await;
    let task_id = create_task(&h).await;
    let pii_email = "alice.secret@example.com";
    let (st, minted): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        Some(&MintReceiptRequest {
            verifier_verdicts: vec![serde_json::json!({"note": format!("contact {pii_email}")})],
            redact_pii: true,
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(minted.redacted);
    let payload_str = serde_json::to_string(&minted.payload).unwrap();
    assert!(
        !payload_str.contains(pii_email),
        "raw PII email must be scrubbed from signed payload"
    );
    assert!(!minted.pre_redaction_payload_sha256.as_str().is_empty());

    let (_, v): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, minted.receipt_id),
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert!(v.result.valid);
    assert_eq!(v.result.status, ReceiptVerificationStatus::Verified);

    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn test_5_offline_cli_verification() {
    let h = spawn_server().await;
    let task_id = create_task(&h).await;

    let (_, minted): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        Some(&MintReceiptRequest::default()),
    )
    .await;
    let (_, keyring): (StatusCode, ReceiptKeyringResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!("{}/v1/keys/receipts", h.base_url),
        None,
    )
    .await;

    // Shut down orbitd completely BEFORE running offline CLI verification
    h.shutdown.cancel();
    let _ = h.srv.await;

    let receipt_file = h.dir.path().join("receipt.json");
    let keyring_file = h.dir.path().join("keyring.json");
    let tampered_file = h.dir.path().join("receipt-tampered.json");
    std::fs::write(
        &receipt_file,
        serde_json::to_string_pretty(&minted).unwrap(),
    )
    .unwrap();
    std::fs::write(
        &keyring_file,
        serde_json::to_string_pretty(&keyring).unwrap(),
    )
    .unwrap();

    // Valid offline verify exits 0
    let ok_out = Command::new(find_workspace_bin("orbit"))
        .args(["receipts", "verify"])
        .arg(&receipt_file)
        .arg("--keyring")
        .arg(&keyring_file)
        .output()
        .await
        .expect("run orbit CLI");
    assert!(
        ok_out.status.success(),
        "expected exit 0, got {:?}: stdout={}, stderr={}",
        ok_out.status,
        String::from_utf8_lossy(&ok_out.stdout),
        String::from_utf8_lossy(&ok_out.stderr)
    );

    // Tamper 1 char in signature_hex -> offline verify MUST exit non-zero
    let mut bad = minted;
    let mut sig: Vec<char> = bad.envelope.signature_hex.chars().collect();
    sig[0] = if sig[0] == 'a' { 'b' } else { 'a' };
    bad.envelope.signature_hex = sig.into_iter().collect();
    std::fs::write(&tampered_file, serde_json::to_string_pretty(&bad).unwrap()).unwrap();

    let bad_out = Command::new(find_workspace_bin("orbit"))
        .args(["receipts", "verify"])
        .arg(&tampered_file)
        .arg("--keyring")
        .arg(&keyring_file)
        .output()
        .await
        .expect("run orbit CLI on tampered receipt");
    assert!(
        !bad_out.status.success(),
        "expected non-zero exit on tampered receipt"
    );
}

#[tokio::test]
async fn test_6_high4_tool_calls_redaction_and_accuracy() {
    let h = spawn_server().await;
    let task_id = create_task(&h).await;

    // 1. Clean payload with redact_pii=true MUST report redacted=false (no `any || true` bug)
    let (st, clean): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        Some(&MintReceiptRequest {
            tool_calls: vec![orbit_core::ToolCallProofEntry {
                seq: 1,
                tool_name: "git.status".into(),
                args_sha256: ContentDigest::new(sha256_hex(b"a")).unwrap(),
                output_sha256: ContentDigest::new(sha256_hex(b"b")).unwrap(),
                exit_code: Some(0),
                duration_ms: 10,
            }],
            redact_pii: true,
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(
        !clean.redacted,
        "redacted must be false when no PII/secret was present"
    );

    // 2. PII inside tool_calls MUST be scrubbed while preserving signature validity
    let secret_email = "ops.hidden@example.com";
    let (st, scrubbed): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        Some(&MintReceiptRequest {
            tool_calls: vec![orbit_core::ToolCallProofEntry {
                seq: 1,
                tool_name: format!("http.get:{secret_email}"),
                args_sha256: ContentDigest::new(sha256_hex(b"a")).unwrap(),
                output_sha256: ContentDigest::new(sha256_hex(b"b")).unwrap(),
                exit_code: Some(0),
                duration_ms: 10,
            }],
            redact_pii: true,
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(scrubbed.redacted);
    assert!(
        !serde_json::to_string(&scrubbed.payload)
            .unwrap()
            .contains(secret_email),
        "PII inside tool_calls must be redacted"
    );
    let (_, v): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, scrubbed.receipt_id),
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert!(v.result.valid);
    assert_eq!(v.result.status, ReceiptVerificationStatus::Verified);

    h.shutdown.cancel();
    let _ = h.srv.await;
}
