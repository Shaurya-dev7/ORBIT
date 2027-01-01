//! Integration tests spawning the real `orbit-signer` daemon as a separate OS process.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use orbit_core::{
    decode_receipt_payload_unverified, sha256_hex, verify_receipt_offline, ActionOutcomeRecord,
    AttemptEpoch, ContentDigest, EffectReversibilityClass, ReceiptId, ReceiptVerificationStatus,
    RunReceiptUnsignedInput, SandboxEnforcementTier, SignerTrustTier, SigningKeyStatus, TaskId,
    TenantId, WorkerIdentityBinding, WorkflowId,
};
use orbit_signer::{
    default_signer_endpoint, ExternalKmsSigner, InMemoryKmsBackend, IsolatedSocketSigner,
    ReceiptSigner,
};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::process::Command;
use uuid::Uuid;

fn sample_input(seq_tag: &str) -> RunReceiptUnsignedInput {
    let now = OffsetDateTime::now_utc();
    RunReceiptUnsignedInput {
        receipt_id: ReceiptId::from_uuid(Uuid::new_v4()),
        worker: WorkerIdentityBinding {
            tenant_id: TenantId::new("tenant-iso").unwrap(),
            project_id: None,
            workflow_id: Some(WorkflowId::from_uuid(Uuid::new_v4())),
            task_id: TaskId::from_uuid(Uuid::new_v4()),
            attempt_epoch: AttemptEpoch::new(1),
            worker_id: "worker-iso-1".to_string(),
            worker_pool_id: None,
            worker_attestation_sha256: ContentDigest::new(sha256_hex(b"att-1")).unwrap(),
            sandbox_enforcement_tier: SandboxEnforcementTier::OsEnforcedOci,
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
        pre_redaction_payload_sha256: ContentDigest::new(sha256_hex(seq_tag.as_bytes())).unwrap(),
        redacted: false,
        started_at: now,
        completed_at: now,
    }
}

#[tokio::test]
async fn isolated_signer_daemon_signs_rotates_and_revokes_over_ipc() {
    let dir = TempDir::new().unwrap();
    let endpoint = default_signer_endpoint(Uuid::new_v4());
    let keystore = dir.path().join("receipt-keys.json");

    let bin = env!("CARGO_BIN_EXE_orbit-signer");
    let mut child = Command::new(bin)
        .args(["--endpoint", &endpoint, "--keystore"])
        .arg(&keystore)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn orbit-signer binary");

    let client = IsolatedSocketSigner::new(&endpoint);
    // Wait up to 3s for pipe/socket readiness
    let mut ready = false;
    for _ in 0..60 {
        if client.active_key().await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "orbit-signer daemon did not become ready in time");

    let k1 = client.active_key().await.unwrap();
    assert_eq!(k1.signer_trust_tier, SignerTrustTier::IsolatedProcess);
    assert_eq!(k1.status, SigningKeyStatus::Active);

    // Sign R1 and R2 under k1 -> monotonic signer_seq 1, 2
    let r1 = client
        .sign_receipt_payload(sample_input("r1"))
        .await
        .unwrap();
    let r2 = client
        .sign_receipt_payload(sample_input("r2"))
        .await
        .unwrap();
    let p1 = decode_receipt_payload_unverified(&r1).unwrap();
    let p2 = decode_receipt_payload_unverified(&r2).unwrap();
    assert_eq!(p1.signer_seq, 1);
    assert_eq!(p2.signer_seq, 2);
    assert_eq!(p1.signer_trust_tier, SignerTrustTier::IsolatedProcess);

    // Rotate -> k2 active, k1 verify_only
    let k2 = client.rotate_key().await.unwrap();
    assert_ne!(k1.kid, k2.kid);
    let r3 = client
        .sign_receipt_payload(sample_input("r3"))
        .await
        .unwrap();
    let keyring = client.list_public_keys().await.unwrap();
    assert_eq!(keyring.len(), 2);

    let v1 = verify_receipt_offline(&r1, &keyring, None, true);
    assert!(v1.valid);
    assert_eq!(v1.status, ReceiptVerificationStatus::VerifiedHistoricalKey);

    let v3 = verify_receipt_offline(&r3, &keyring, None, true);
    assert!(v3.valid);
    assert_eq!(v3.status, ReceiptVerificationStatus::Verified);

    // Revoke k1 -> strict verification fails with KeyRevoked
    let rev = client.revoke_key(&k1.kid, "key rotated out").await.unwrap();
    assert_eq!(rev.status, SigningKeyStatus::Revoked);
    let keyring_after = client.list_public_keys().await.unwrap();
    let v1_rev = verify_receipt_offline(&r1, &keyring_after, None, true);
    assert!(!v1_rev.valid);
    assert!(matches!(
        v1_rev.status,
        ReceiptVerificationStatus::KeyRevoked { .. }
    ));

    // Clean shutdown
    client.shutdown_daemon().await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .expect("daemon exit timeout")
        .unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn external_kms_signer_stamps_external_kms_tier() {
    let kms = ExternalKmsSigner::new(InMemoryKmsBackend::new().unwrap());
    let key = kms.active_key().await.unwrap();
    assert_eq!(key.signer_trust_tier, SignerTrustTier::ExternalKms);
    let r = kms
        .sign_receipt_payload(sample_input("kms-1"))
        .await
        .unwrap();
    let keys = kms.list_public_keys().await.unwrap();
    let v = verify_receipt_offline(&r, &keys, None, true);
    assert!(v.valid);
    assert_eq!(v.signer_trust_tier, Some(SignerTrustTier::ExternalKms));
}
