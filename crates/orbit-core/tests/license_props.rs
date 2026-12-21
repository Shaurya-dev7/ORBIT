use orbit_core::{
    parse_verifying_key_hex, require_license_tier, sign_license_claims_with_seed,
    verify_license_key, CoreError, LicenseClaims, LicenseStatus, LicenseTier, OrbitClock,
    VirtualClock,
};
use time::{Duration, OffsetDateTime};

#[test]
fn community_license_is_valid_by_default() {
    let status = LicenseStatus::community();
    assert_eq!(status.tier, LicenseTier::Community);
    assert!(status.valid);
    assert!(require_license_tier(&status, LicenseTier::Community, "core").is_ok());
    assert!(matches!(
        require_license_tier(&status, LicenseTier::Enterprise, "oidc_rbac"),
        Err(CoreError::LicenseTierRequired { .. })
    ));
}

#[test]
fn ed25519_license_sign_verify_and_virtual_clock_expiry() {
    let start = OffsetDateTime::from_unix_timestamp(1_760_000_000).expect("valid ts");
    let clock = VirtualClock::new(start);
    let seed = [42u8; 32];
    let claims = LicenseClaims {
        license_id: "lic_test_001".to_string(),
        tier: LicenseTier::Enterprise,
        subject: "Acme Robotics Inc.".to_string(),
        issued_at: start,
        expires_at: Some(start + Duration::days(30)),
        max_tenants: Some(50),
        max_concurrent_tasks: Some(500),
        features: vec!["oidc_rbac".to_string(), "multi_region".to_string()],
    };

    let (token, pk) = sign_license_claims_with_seed(&claims, &seed).expect("sign");
    assert!(token.starts_with("orb_lic_v1."));

    let status = verify_license_key(&token, &pk, clock.now()).expect("verify");
    assert_eq!(status.tier, LicenseTier::Enterprise);
    assert!(status.valid);
    assert_eq!(status.subject.as_deref(), Some("Acme Robotics Inc."));
    assert_eq!(status.max_tenants, Some(50));
    assert!(require_license_tier(&status, LicenseTier::Startup, "analytics").is_ok());
    assert!(require_license_tier(&status, LicenseTier::Enterprise, "oidc_rbac").is_ok());

    // Advance VirtualClock past 30 days -> LicenseExpired
    clock.advance(Duration::days(31));
    let expired = verify_license_key(&token, &pk, clock.now());
    assert!(matches!(expired, Err(CoreError::LicenseExpired { .. })));
}

#[test]
fn tampered_license_and_wrong_key_fail_closed() {
    let start = OffsetDateTime::from_unix_timestamp(1_760_000_000).expect("valid ts");
    let seed = [7u8; 32];
    let wrong_seed = [9u8; 32];
    let claims = LicenseClaims {
        license_id: "lic_test_002".to_string(),
        tier: LicenseTier::Startup,
        subject: "Startup Co".to_string(),
        issued_at: start,
        expires_at: None,
        max_tenants: None,
        max_concurrent_tasks: None,
        features: vec![],
    };

    let (token, pk) = sign_license_claims_with_seed(&claims, &seed).expect("sign");
    let (_, wrong_pk) = sign_license_claims_with_seed(&claims, &wrong_seed).expect("wrong sign");

    assert!(matches!(
        verify_license_key(&token, &wrong_pk, start),
        Err(CoreError::LicenseInvalid { .. })
    ));

    // Flip a character in the payload segment
    let mut bytes = token.as_bytes().to_vec();
    let idx = "orb_lic_v1.".len() + 3;
    bytes[idx] = if bytes[idx] == b'A' { b'B' } else { b'A' };
    let tampered = String::from_utf8(bytes).expect("utf8");
    assert!(matches!(
        verify_license_key(&tampered, &pk, start),
        Err(CoreError::LicenseInvalid { .. })
    ));

    // Hex parser validation
    let hex_pk = pk.iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(parse_verifying_key_hex(&hex_pk).expect("hex"), pk);
    assert!(parse_verifying_key_hex("deadbeef").is_err());
}
