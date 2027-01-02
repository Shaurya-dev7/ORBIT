use orbit_core::{
    derive_gatekeeper_release_token, evaluate_gatekeeper_policy, extract_model_family,
    validate_verifier_separation, verify_gatekeeper_release_token, ActionRiskClass, AttemptEpoch,
    AttestationId, ContentDigest, DeterministicCheckOutcome, GatekeeperPolicyInput,
    GatekeeperVerdict, ReceiptId, ReceiptVerificationStatus, ReleaseTokenId,
    ReleaseTokenRequestScope, RequiredCheckSpec, TaskId, TenantId, TrustTier, VerifierAttestation,
    VerifierDecision,
};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

fn digest(ch: char) -> ContentDigest {
    ContentDigest::new(std::iter::repeat_n(ch, 64).collect::<String>()).unwrap()
}

fn base_input(risk: ActionRiskClass, trust: TrustTier) -> GatekeeperPolicyInput {
    let now = OffsetDateTime::UNIX_EPOCH;
    GatekeeperPolicyInput {
        card_status: "active".to_string(),
        card_digest: digest('a'),
        schedule_eligible: true,
        required_checks: vec![
            RequiredCheckSpec {
                check_id: "rcpt".to_string(),
                kind: "signed_receipt".to_string(),
                required: true,
                config: json!({}),
            },
            RequiredCheckSpec {
                check_id: "taint".to_string(),
                kind: "taint_clean".to_string(),
                required: true,
                config: json!({}),
            },
            RequiredCheckSpec {
                check_id: "xfam".to_string(),
                kind: "cross_family_verifier".to_string(),
                required: true,
                config: json!({}),
            },
            RequiredCheckSpec {
                check_id: "unit".to_string(),
                kind: "deterministic_test".to_string(),
                required: true,
                config: json!({}),
            },
        ],
        trust_tier: trust,
        scope: ReleaseTokenRequestScope {
            tool_id: "deploy.prod".to_string(),
            action_class: "external_write".to_string(),
            target_digest: digest('b'),
            action_risk_class: risk,
        },
        receipt_verification: Some(ReceiptVerificationStatus::Verified),
        receipt_card_digest_match: true,
        receipt_taint_clean: true,
        verifier_attestation: Some(VerifierAttestation {
            attestation_id: AttestationId::from_uuid(Uuid::nil()),
            tenant_id: TenantId::new("t-1").unwrap(),
            task_id: TaskId::from_uuid(Uuid::nil()),
            attempt_epoch: AttemptEpoch::new(1),
            receipt_id: ReceiptId::from_uuid(Uuid::nil()),
            card_digest: digest('a'),
            worker_model_pin: "anthropic/claude-sonnet-4".to_string(),
            verifier_model_family: "openai/gpt-5".to_string(),
            verdict: VerifierDecision::Pass,
            evidence_sha256: digest('c'),
            rationale_codes: vec!["all_green".to_string()],
            created_at: now,
        }),
        deterministic_checks: vec![DeterministicCheckOutcome {
            check_id: "unit".to_string(),
            kind: "deterministic_test".to_string(),
            passed: true,
            summary: "ok".to_string(),
        }],
        human_approved_by: None,
        now,
    }
}

#[test]
fn self_attestation_and_same_family_verifier_fail_closed() {
    assert_eq!(extract_model_family("claude-sonnet-4"), "anthropic");
    assert_eq!(extract_model_family("openai/gpt-5"), "openai");
    assert_eq!(extract_model_family("gemini-2.5-pro"), "google");

    assert!(validate_verifier_separation("anthropic/claude-sonnet-4", "openai", true).is_err());
    assert!(
        validate_verifier_separation("anthropic/claude-sonnet-4", "claude-opus-4", false).is_err()
    );
    assert!(validate_verifier_separation("anthropic/claude-sonnet-4", "openai", false).is_ok());
    assert!(
        validate_verifier_separation("anthropic/claude-sonnet-4", "deterministic_only", false)
            .is_ok()
    );
}

#[test]
fn gatekeeper_denies_tampered_tainted_missing_checks_and_unapproved_irreversible_wide() {
    // Tampered receipt
    let mut i = base_input(ActionRiskClass::ReversibleNarrow, TrustTier::Scheduled);
    i.receipt_verification = Some(ReceiptVerificationStatus::TamperedPayload);
    assert!(matches!(
        evaluate_gatekeeper_policy(&i),
        GatekeeperVerdict::Denied { .. }
    ));

    // Tainted run
    let mut i = base_input(ActionRiskClass::ReversibleNarrow, TrustTier::Scheduled);
    i.receipt_taint_clean = false;
    assert!(matches!(
        evaluate_gatekeeper_policy(&i),
        GatekeeperVerdict::Denied { .. }
    ));

    // Missing deterministic check
    let mut i = base_input(ActionRiskClass::ReversibleNarrow, TrustTier::Scheduled);
    i.deterministic_checks.clear();
    assert!(matches!(
        evaluate_gatekeeper_policy(&i),
        GatekeeperVerdict::Denied { .. }
    ));

    // IrreversibleWide ALWAYS requires human approval even on Scheduled
    let mut i = base_input(ActionRiskClass::IrreversibleWide, TrustTier::Scheduled);
    assert!(matches!(
        evaluate_gatekeeper_policy(&i),
        GatekeeperVerdict::Denied { error_code, .. } if error_code == "GATEKEEPER_APPROVAL_REQUIRED"
    ));

    i.human_approved_by = Some("alice@example.com".to_string());
    assert!(matches!(
        evaluate_gatekeeper_policy(&i),
        GatekeeperVerdict::Approved { approved_via, .. } if approved_via == "human_approval"
    ));
}

#[test]
fn release_token_binds_every_scope_field_in_constant_time() {
    let tid = ReleaseTokenId::from_uuid(Uuid::from_u128(1));
    let task = TaskId::from_uuid(Uuid::from_u128(2));
    let epoch = AttemptEpoch::new(3);
    let card = digest('a');
    let target = digest('b');
    let tok = derive_gatekeeper_release_token(
        "secret",
        tid,
        "tenant-a",
        task,
        epoch,
        &card,
        "mail.send",
        &target,
    );
    assert!(tok.starts_with("orb_rel_"));
    assert!(verify_gatekeeper_release_token(
        "secret",
        &tok,
        tid,
        "tenant-a",
        task,
        epoch,
        &card,
        "mail.send",
        &target
    ));
    assert!(!verify_gatekeeper_release_token(
        "secret",
        &tok,
        tid,
        "tenant-a",
        TaskId::from_uuid(Uuid::from_u128(99)),
        epoch,
        &card,
        "mail.send",
        &target
    ));
    assert!(!verify_gatekeeper_release_token(
        "secret",
        &tok,
        tid,
        "tenant-a",
        task,
        AttemptEpoch::new(4),
        &card,
        "mail.send",
        &target
    ));
    assert!(!verify_gatekeeper_release_token(
        "secret",
        &tok,
        tid,
        "tenant-a",
        task,
        epoch,
        &digest('c'),
        "mail.send",
        &target
    ));
    assert!(!verify_gatekeeper_release_token(
        "secret",
        &tok,
        tid,
        "tenant-a",
        task,
        epoch,
        &card,
        "mail.other",
        &target
    ));
    assert!(!verify_gatekeeper_release_token(
        "secret",
        &tok,
        tid,
        "tenant-a",
        task,
        epoch,
        &card,
        "mail.send",
        &digest('d')
    ));
}

#[test]
fn router_prefixed_same_family_models_are_rejected() {
    use orbit_core::{extract_model_family, validate_verifier_separation};

    assert_eq!(extract_model_family("openrouter/openai/gpt-4o"), "openai");
    assert_eq!(extract_model_family("azure/gpt-4o"), "openai");
    assert_eq!(
        extract_model_family("bedrock/anthropic.claude-3-5-sonnet"),
        "anthropic"
    );
    assert_eq!(extract_model_family("vertex/gemini-2.5-pro"), "google");
    assert_eq!(
        extract_model_family("fireworks/accounts/meta-llama/llama-3"),
        "meta"
    );
    assert_eq!(extract_model_family("together/qwen/qwen2.5-72b"), "qwen");

    // Same family via router prefix MUST fail closed
    assert!(
        validate_verifier_separation("openai/gpt-5", "openrouter/openai/gpt-4o", false).is_err()
    );
    assert!(validate_verifier_separation("openai/gpt-5", "azure/gpt-4o", false).is_err());
    assert!(validate_verifier_separation(
        "anthropic/claude-3.5-sonnet",
        "bedrock/anthropic.claude-3",
        false
    )
    .is_err());
    assert!(
        validate_verifier_separation("google/gemini-2.5-pro", "vertex/gemini-2.5", false).is_err()
    );
    // CodeRabbit #9: bare alias & regional Bedrock prefix MUST resolve to underlying family
    assert_eq!(extract_model_family("claude"), "anthropic");
    assert_eq!(
        extract_model_family("bedrock/us.anthropic.claude-3-5-sonnet"),
        "anthropic"
    );
    assert!(validate_verifier_separation("anthropic/claude-sonnet-4", "claude", false).is_err());
    assert!(validate_verifier_separation(
        "anthropic/claude-sonnet-4",
        "bedrock/us.anthropic.claude-3-5-sonnet",
        false
    )
    .is_err());

    // Genuine cross-family through routers MUST pass
    assert!(
        validate_verifier_separation("openai/gpt-5", "bedrock/anthropic.claude-3", false).is_ok()
    );
}
