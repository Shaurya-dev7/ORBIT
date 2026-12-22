use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey};
use orbit_core::{
    evaluate_license_policy_with_revoked, parse_verifying_key_hex, require_license_tier,
    sign_license_claims_with_seed, verify_license_against_keyring,
    verify_license_against_keyring_with_revoked, verify_license_key, verify_license_with_context,
    CoreError, LicenseClaims, LicenseEvalContext, LicenseStatus, LicenseTier, OrbitClock,
    VirtualClock, LICENSE_TOKEN_PREFIX,
};
use time::{Duration, OffsetDateTime};

fn base_claims(issued_at: OffsetDateTime) -> LicenseClaims {
    LicenseClaims {
        license_id: "lic_test_001".to_string(),
        tier: LicenseTier::Enterprise,
        subject: "Acme Robotics Inc.".to_string(),
        kid: "k1".to_string(),
        issued_at,
        not_before: Some(issued_at),
        expires_at: Some(issued_at + Duration::days(30)),
        grace_hours: 0,
        max_orbit_version: None,
        deployment_binding: None,
        max_tenants: Some(50),
        max_concurrent_tasks: Some(500),
        features: vec!["oidc_rbac".to_string(), "multi_region".to_string()],
    }
}

#[test]
fn community_license_is_valid_by_default() {
    let status = LicenseStatus::community();
    assert_eq!(status.tier, LicenseTier::Community);
    assert!(status.valid);
    assert!(!status.in_grace_period);
    assert!(require_license_tier(&status, LicenseTier::Community, "core").is_ok());
    assert!(matches!(
        require_license_tier(&status, LicenseTier::Enterprise, "oidc_rbac"),
        Err(CoreError::LicenseTierRequired { .. })
    ));
}

#[test]
fn ed25519_license_sign_verify_grace_and_virtual_clock_expiry() {
    let start = OffsetDateTime::from_unix_timestamp(1_760_000_000).expect("valid ts");
    let clock = VirtualClock::new(start);
    let seed = [42u8; 32];
    let mut claims = base_claims(start);
    claims.grace_hours = 72;

    let (token, pk) = sign_license_claims_with_seed(&claims, &seed).expect("sign");
    assert!(token.starts_with(LICENSE_TOKEN_PREFIX));

    let status = verify_license_key(&token, &pk, clock.now()).expect("verify");
    assert_eq!(status.tier, LicenseTier::Enterprise);
    assert!(status.valid);
    assert!(!status.in_grace_period);
    assert_eq!(status.subject.as_deref(), Some("Acme Robotics Inc."));
    assert_eq!(status.max_tenants, Some(50));
    assert!(require_license_tier(&status, LicenseTier::Startup, "analytics").is_ok());
    assert!(require_license_tier(&status, LicenseTier::Enterprise, "oidc_rbac").is_ok());

    // Advance VirtualClock to Day 31 (within 72h grace period)
    clock.advance(Duration::days(31));
    let grace_status = verify_license_key(&token, &pk, clock.now()).expect("grace verify");
    assert!(grace_status.valid);
    assert!(grace_status.in_grace_period);
    assert_eq!(grace_status.detail.as_deref(), Some("LICENSE_GRACE_PERIOD"));

    // Advance VirtualClock past Day 33 (beyond 72h grace period) -> LicenseExpired
    clock.advance(Duration::days(3));
    let expired = verify_license_key(&token, &pk, clock.now());
    assert!(matches!(expired, Err(CoreError::LicenseExpired { .. })));

    // Zero grace_hours expires immediately at expires_at
    claims.grace_hours = 0;
    let (no_grace_tok, pk2) = sign_license_claims_with_seed(&claims, &seed).expect("sign");
    let expired_imm = verify_license_key(&no_grace_tok, &pk2, start + Duration::days(30));
    assert!(matches!(expired_imm, Err(CoreError::LicenseExpired { .. })));
}

#[test]
fn tampered_payload_tampered_sig_missing_domain_and_small_order_key_rejected() {
    let start = OffsetDateTime::from_unix_timestamp(1_760_000_000).expect("valid ts");
    let seed = [7u8; 32];
    let wrong_seed = [9u8; 32];
    let mut claims = base_claims(start);
    claims.tier = LicenseTier::Startup;
    claims.expires_at = None;

    let (token, pk) = sign_license_claims_with_seed(&claims, &seed).expect("sign");
    let (_, wrong_pk) = sign_license_claims_with_seed(&claims, &wrong_seed).expect("wrong sign");

    assert!(matches!(
        verify_license_key(&token, &wrong_pk, start),
        Err(CoreError::LicenseInvalid { .. })
    ));

    // 1-bit payload tampering
    let (payload_b64, sig_b64) = token
        .strip_prefix(LICENSE_TOKEN_PREFIX)
        .unwrap()
        .split_once('.')
        .unwrap();
    let mut p_bytes = URL_SAFE_NO_PAD.decode(payload_b64).unwrap();
    p_bytes[5] ^= 0x01;
    let tampered_payload = format!(
        "{LICENSE_TOKEN_PREFIX}{}.{sig_b64}",
        URL_SAFE_NO_PAD.encode(&p_bytes)
    );
    assert!(matches!(
        verify_license_key(&tampered_payload, &pk, start),
        Err(CoreError::LicenseInvalid { .. })
    ));

    // 1-bit signature tampering
    let mut s_bytes = URL_SAFE_NO_PAD.decode(sig_b64).unwrap();
    s_bytes[10] ^= 0x01;
    let tampered_sig = format!(
        "{LICENSE_TOKEN_PREFIX}{payload_b64}.{}",
        URL_SAFE_NO_PAD.encode(&s_bytes)
    );
    assert!(matches!(
        verify_license_key(&tampered_sig, &pk, start),
        Err(CoreError::LicenseInvalid { .. })
    ));

    // Missing domain separation (raw signature over payload_bytes without `orbit-license-v1\0`)
    let raw_payload = serde_json::to_vec(&claims).unwrap();
    let raw_sig = SigningKey::from_bytes(&seed).sign(&raw_payload);
    let no_domain_tok = format!(
        "{LICENSE_TOKEN_PREFIX}{}.{}",
        URL_SAFE_NO_PAD.encode(&raw_payload),
        URL_SAFE_NO_PAD.encode(raw_sig.to_bytes())
    );
    assert!(matches!(
        verify_license_key(&no_domain_tok, &pk, start),
        Err(CoreError::LicenseInvalid { .. })
    ));

    // Small-order / all-zero public key rejected by verify_strict
    let zero_pk = [0u8; 32];
    assert!(matches!(
        verify_license_key(&token, &zero_pk, start),
        Err(CoreError::LicenseInvalid { .. })
    ));

    // Hex parser validation
    let hex_pk = pk.iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(parse_verifying_key_hex(&hex_pk).expect("hex"), pk);
    assert!(parse_verifying_key_hex("deadbeef").is_err());
}

#[test]
fn clock_rollback_binding_version_revocation_and_key_rotation() {
    let start = OffsetDateTime::from_unix_timestamp(1_760_000_000).expect("valid ts");
    let seed_k1 = [11u8; 32];
    let seed_k2 = [22u8; 32];

    let mut claims = base_claims(start);
    claims.deployment_binding = Some("prod-us-east-1".to_string());
    claims.max_orbit_version = Some("1.5.0".to_string());

    let (tok_k1, pk_k1) = sign_license_claims_with_seed(&claims, &seed_k1).expect("sign k1");
    claims.kid = "k2".to_string();
    claims.license_id = "lic_test_002".to_string();
    let (tok_k2, pk_k2) = sign_license_claims_with_seed(&claims, &seed_k2).expect("sign k2");

    let keyring = [("k1", pk_k1), ("k2", pk_k2)];

    let mut ctx = LicenseEvalContext::new(start + Duration::hours(1), "1.0.0");
    ctx.deployment_id = Some("prod-us-east-1".to_string());
    ctx.clock_watermark = Some(start + Duration::minutes(30));

    // Both k1 and k2 verify cleanly against the multi-key ring
    let st1 = verify_license_against_keyring(&tok_k1, &keyring, &ctx).expect("k1 ok");
    assert_eq!(st1.kid.as_deref(), Some("k1"));
    let st2 = verify_license_against_keyring(&tok_k2, &keyring, &ctx).expect("k2 ok");
    assert_eq!(st2.kid.as_deref(), Some("k2"));

    // Clock rollback behind watermark (10 minutes behind watermark, beyond 300s skew)
    let mut rollback_wm_ctx = ctx.clone();
    rollback_wm_ctx.now = start + Duration::minutes(20);
    assert!(matches!(
        verify_license_against_keyring(&tok_k1, &keyring, &rollback_wm_ctx),
        Err(CoreError::LicenseClockRollback { .. })
    ));

    // Clock rollback behind issued_at
    let mut rollback_issued_ctx = ctx.clone();
    rollback_issued_ctx.clock_watermark = None;
    rollback_issued_ctx.now = start - Duration::minutes(10);
    assert!(matches!(
        verify_license_against_keyring(&tok_k1, &keyring, &rollback_issued_ctx),
        Err(CoreError::LicenseClockRollback { .. })
    ));

    // Wrong deployment binding
    let mut wrong_dep_ctx = ctx.clone();
    wrong_dep_ctx.deployment_id = Some("staging-eu-west".to_string());
    assert!(matches!(
        verify_license_with_context(&tok_k1, &pk_k1, &wrong_dep_ctx),
        Err(CoreError::LicenseBindingMismatch { .. })
    ));

    // Max ORBIT version exceeded
    let mut ver_ctx = ctx.clone();
    ver_ctx.orbit_version = "2.0.0".to_string();
    assert!(matches!(
        verify_license_against_keyring(&tok_k1, &keyring, &ver_ctx),
        Err(CoreError::LicenseVersionExceeded { .. })
    ));

    // Revoked license_id
    let revoked = ["lic_test_002"];
    assert!(matches!(
        verify_license_against_keyring_with_revoked(&tok_k2, &keyring, &ctx, &revoked),
        Err(CoreError::LicenseRevoked { .. })
    ));
    assert!(matches!(
        evaluate_license_policy_with_revoked(&claims, &ctx, &revoked),
        Err(CoreError::LicenseRevoked { .. })
    ));
}
