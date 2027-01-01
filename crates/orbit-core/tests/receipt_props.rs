//! Property & unit tests for pure `orbit-core::receipt` DSSE envelopes and offline verification.

use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey};
use orbit_core::{
    build_dsse_pae, canonical_json_bytes, canonicalize_json_rfc8785,
    compute_tool_calls_merkle_root, hex_encode_lower, sha256_hex, verify_receipt_offline,
    wrap_signed_receipt, ActionOutcomeRecord, AttemptEpoch, ContentDigest,
    EffectReversibilityClass, ReceiptId, ReceiptVerificationStatus, RunReceiptPayload,
    RunReceiptUnsignedInput, SandboxEnforcementTier, SignedRunReceipt, SignerTrustTier,
    SigningKeyRecord, SigningKeyStatus, TaskId, TenantId, ToolCallProofEntry,
    WorkerIdentityBinding, WorkflowId, RECEIPT_PAYLOAD_TYPE,
};
use proptest::prelude::*;
use time::OffsetDateTime;
use uuid::Uuid;

fn fixed_time(secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_760_000_000 + secs).expect("valid ts")
}

fn digest_of(label: &str) -> ContentDigest {
    ContentDigest::new(sha256_hex(label.as_bytes())).unwrap()
}

fn sample_worker() -> WorkerIdentityBinding {
    WorkerIdentityBinding {
        tenant_id: TenantId::new("tenant-alpha").unwrap(),
        project_id: Some("proj-1".to_string()),
        workflow_id: Some(WorkflowId::from_uuid(Uuid::from_u128(10))),
        task_id: TaskId::from_uuid(Uuid::from_u128(20)),
        attempt_epoch: AttemptEpoch::new(3),
        worker_id: "worker-pool-01".to_string(),
        worker_pool_id: Some("pool-a".to_string()),
        worker_attestation_sha256: digest_of("attestation-v1"),
        sandbox_enforcement_tier: SandboxEnforcementTier::OsEnforcedOci,
    }
}

fn sample_unsigned(redacted: bool) -> RunReceiptUnsignedInput {
    let mut effect_counts = BTreeMap::new();
    effect_counts.insert("local_workspace".to_string(), 2);
    effect_counts.insert("irreversible_external".to_string(), 0);
    RunReceiptUnsignedInput {
        receipt_id: ReceiptId::from_uuid(Uuid::from_u128(99)),
        worker: sample_worker(),
        workspace_proof: None,
        tool_calls: vec![
            ToolCallProofEntry {
                seq: 1,
                tool_name: "fs.read".to_string(),
                args_sha256: digest_of("a1"),
                output_sha256: digest_of("o1"),
                exit_code: Some(0),
                duration_ms: 12,
            },
            ToolCallProofEntry {
                seq: 2,
                tool_name: "fs.write".to_string(),
                args_sha256: digest_of("a2"),
                output_sha256: digest_of("o2"),
                exit_code: Some(0),
                duration_ms: 25,
            },
        ],
        verifier_verdicts: vec![serde_json::json!({"verdict": "pass", "tier": "deterministic"})],
        effect_counts,
        action_outcomes: vec![ActionOutcomeRecord {
            action_class: "workspace.commit".to_string(),
            reversibility_class: EffectReversibilityClass::LocalWorkspace,
            verification_status: "passed".to_string(),
            conflict_status: "clean".to_string(),
            human_override: None,
        }],
        pre_redaction_payload_sha256: digest_of("pre-redaction-canonical"),
        redacted,
        started_at: fixed_time(1),
        completed_at: fixed_time(10),
    }
}

fn sign_with(
    seed: [u8; 32],
    kid: &str,
    status: SigningKeyStatus,
    unsigned: RunReceiptUnsignedInput,
    signed_at: OffsetDateTime,
) -> (SigningKeyRecord, SignedRunReceipt, RunReceiptPayload) {
    let sk = SigningKey::from_bytes(&seed);
    let pk_hex = hex_encode_lower(sk.verifying_key().as_bytes());
    let key_rec = SigningKeyRecord {
        kid: kid.to_string(),
        public_key_hex: pk_hex,
        signer_trust_tier: SignerTrustTier::IsolatedProcess,
        status,
        created_at: fixed_time(0),
        rotated_at: None,
        revoked_at: None,
        revocation_reason: None,
    };
    let payload = unsigned.into_payload(
        kid.to_string(),
        SignerTrustTier::IsolatedProcess,
        1,
        signed_at,
    );
    let canon = canonical_json_bytes(&payload).unwrap();
    let pae = build_dsse_pae(RECEIPT_PAYLOAD_TYPE, &canon);
    let sig = sk.sign(&pae);
    let env =
        wrap_signed_receipt(kid.to_string(), &payload, hex_encode_lower(&sig.to_bytes())).unwrap();
    (key_rec, env, payload)
}

#[test]
fn valid_receipt_verifies_and_one_bit_tamper_fails() {
    let (key, receipt, _) = sign_with(
        [7u8; 32],
        "kid-1",
        SigningKeyStatus::Active,
        sample_unsigned(false),
        fixed_time(11),
    );
    let res = verify_receipt_offline(
        &receipt,
        std::slice::from_ref(&key),
        Some(&sample_worker()),
        true,
    );
    assert!(res.valid);
    assert_eq!(res.status, ReceiptVerificationStatus::Verified);

    // Flip 1 bit in payload_b64 decoded bytes
    let mut bytes = STANDARD.decode(receipt.payload_b64.as_bytes()).unwrap();
    bytes[10] ^= 0x01;
    let mut tampered = receipt.clone();
    tampered.payload_b64 = STANDARD.encode(bytes);
    let res_bad_payload = verify_receipt_offline(&tampered, std::slice::from_ref(&key), None, true);
    assert!(!res_bad_payload.valid);
    assert!(matches!(
        res_bad_payload.status,
        ReceiptVerificationStatus::TamperedPayload | ReceiptVerificationStatus::InvalidSignature
    ));

    // Flip 1 bit in signature_hex
    let mut sig_chars: Vec<char> = receipt.signature_hex.chars().collect();
    sig_chars[0] = if sig_chars[0] == '0' { '1' } else { '0' };
    let mut bad_sig = receipt;
    bad_sig.signature_hex = sig_chars.into_iter().collect();
    let res_bad_sig = verify_receipt_offline(&bad_sig, &[key], None, true);
    assert!(!res_bad_sig.valid);
    assert_eq!(
        res_bad_sig.status,
        ReceiptVerificationStatus::InvalidSignature
    );
}

#[test]
fn rejects_wrong_worker_unknown_key_unsupported_version_and_non_canonical_json() {
    let (key, receipt, _) = sign_with(
        [9u8; 32],
        "kid-1",
        SigningKeyStatus::Active,
        sample_unsigned(false),
        fixed_time(11),
    );

    // Wrong worker identity
    let mut wrong_worker = sample_worker();
    wrong_worker.worker_id = "imposter".to_string();
    let r = verify_receipt_offline(
        &receipt,
        std::slice::from_ref(&key),
        Some(&wrong_worker),
        true,
    );
    assert!(!r.valid);
    assert_eq!(r.status, ReceiptVerificationStatus::WorkerIdentityMismatch);

    // Unknown key
    let r = verify_receipt_offline(&receipt, &[], None, true);
    assert!(!r.valid);
    assert_eq!(r.status, ReceiptVerificationStatus::UnknownKey);

    // Unsupported payload_type
    let mut bad_type = receipt.clone();
    bad_type.payload_type = "application/vnd.orbit.receipt.v999+json".to_string();
    let r = verify_receipt_offline(&bad_type, std::slice::from_ref(&key), None, true);
    assert!(!r.valid);
    assert_eq!(
        r.status,
        ReceiptVerificationStatus::UnsupportedSchemaVersion
    );

    // Non-canonical JSON (pretty whitespace added)
    let raw = STANDARD.decode(receipt.payload_b64.as_bytes()).unwrap();
    let mut spaced = raw;
    spaced.push(b'\n');
    let mut non_canon = receipt;
    non_canon.payload_b64 = STANDARD.encode(spaced);
    let r = verify_receipt_offline(&non_canon, &[key], None, true);
    assert!(!r.valid);
    assert_eq!(r.status, ReceiptVerificationStatus::TamperedPayload);
}

#[test]
fn rotation_keeps_historical_valid_and_revocation_blocks() {
    let (mut key, receipt, _) = sign_with(
        [3u8; 32],
        "kid-rot",
        SigningKeyStatus::Active,
        sample_unsigned(false),
        fixed_time(20),
    );

    // Rotate to VerifyOnly
    key.status = SigningKeyStatus::VerifyOnly;
    key.rotated_at = Some(fixed_time(30));
    let hist = verify_receipt_offline(&receipt, &[key.clone()], None, true);
    assert!(hist.valid);
    assert_eq!(
        hist.status,
        ReceiptVerificationStatus::VerifiedHistoricalKey
    );

    // Revoke AFTER signing: non-strict passes with flag, strict rejects
    key.status = SigningKeyStatus::Revoked;
    key.revoked_at = Some(fixed_time(40));
    key.revocation_reason = Some("scheduled rotation".to_string());
    let non_strict = verify_receipt_offline(&receipt, &[key.clone()], None, false);
    assert!(non_strict.valid);
    assert!(non_strict.revoked_after_signing);
    let strict = verify_receipt_offline(&receipt, &[key.clone()], None, true);
    assert!(!strict.valid);
    assert!(matches!(
        strict.status,
        ReceiptVerificationStatus::KeyRevoked { .. }
    ));

    // Signed AT/AFTER revocation ALWAYS fails even when strict_reject_revoked == false
    key.revoked_at = Some(fixed_time(15));
    let post_revoke = verify_receipt_offline(&receipt, &[key], None, false);
    assert!(!post_revoke.valid);
    assert!(matches!(
        post_revoke.status,
        ReceiptVerificationStatus::KeyRevoked { .. }
    ));
}

#[test]
fn pii_redaction_preserves_pre_redaction_digest_and_validity() {
    let mut unsigned = sample_unsigned(true);
    unsigned.pre_redaction_payload_sha256 = digest_of("secret-containing-raw-payload");
    unsigned.verifier_verdicts = vec![serde_json::json!({"note": "[REDACTED]"})];

    let (key, receipt, payload) = sign_with(
        [11u8; 32],
        "kid-red",
        SigningKeyStatus::Active,
        unsigned,
        fixed_time(50),
    );
    assert!(payload.redacted);
    assert_eq!(
        payload.pre_redaction_payload_sha256,
        digest_of("secret-containing-raw-payload")
    );
    let res = verify_receipt_offline(&receipt, &[key], None, true);
    assert!(res.valid);
    assert_eq!(res.status, ReceiptVerificationStatus::Verified);
}

#[test]
fn canonical_json_and_merkle_root_are_deterministic() {
    let a = serde_json::json!({"z": 1, "a": {"y": 2, "x": 3}});
    let b = serde_json::json!({"a": {"x": 3, "y": 2}, "z": 1});
    assert_eq!(canonicalize_json_rfc8785(&a), canonicalize_json_rfc8785(&b));

    let e1 = sample_unsigned(false).tool_calls;
    let r1 = compute_tool_calls_merkle_root(&e1);
    let r2 = compute_tool_calls_merkle_root(&e1);
    assert_eq!(r1, r2);
    let empty_root = compute_tool_calls_merkle_root(&[]);
    assert_ne!(r1, empty_root);
}

proptest! {
    #[test]
    fn prop_any_seed_signs_and_verifies_strictly(seed in any::<[u8; 32]>()) {
        let (key, receipt, _) = sign_with(
            seed,
            "kid-prop",
            SigningKeyStatus::Active,
            sample_unsigned(false),
            fixed_time(12),
        );
        let res = verify_receipt_offline(&receipt, &[key], Some(&sample_worker()), true);
        prop_assert!(res.valid);
        prop_assert_eq!(res.status, ReceiptVerificationStatus::Verified);
    }
}
