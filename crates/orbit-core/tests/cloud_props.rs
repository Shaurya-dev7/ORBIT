use orbit_core::{
    compute_data_export_digest, decide_low_balance_alert, decrypt_tenant_secret,
    encrypt_tenant_secret, evaluate_credit_access, evaluate_credit_access_with_mode,
    evaluate_invite_acceptance, hash_invite_token, mask_secret_hint, parse_vault_master_key_hex,
    redact_profile_for_deletion, validate_and_normalize_gstin, validate_team_invite_role,
    validate_workspace_deletion_confirmation, AccountType, CoreError, CreditAccessOutcome,
    CreditPricingSchedule, DpdpConsentRecord, LowBalanceAlertKind, MeteredOperation, OrbitClock,
    Role, TenantActivationStatus, TenantBillingProfile, TenantCreditAccount, TenantId,
    TenantInviteRecord, TenantInviteStatus, TenantProfile, VirtualClock,
    DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD, LOW_BALANCE_WARNING_THRESHOLD_NANO_USD,
};
use time::{Duration, OffsetDateTime};

#[test]
fn byok_aes_gcm_roundtrip_and_aad_tenant_provider_binding() {
    let master_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let master_key = parse_vault_master_key_hex(master_hex).expect("valid master key");
    let nonce = [7u8; 12];
    let tenant_a = TenantId::new("tenant_a").unwrap();
    let tenant_b = TenantId::new("tenant_b").unwrap();

    let secret = "sk-tenant-a-super-secret-9a2f";
    let ct =
        encrypt_tenant_secret(&master_key, &nonce, &tenant_a, "openai", secret).expect("encrypt");

    let pt = decrypt_tenant_secret(&master_key, &nonce, &tenant_a, "openai", &ct)
        .expect("decrypt same tenant+provider");
    assert_eq!(pt, secret);

    assert!(matches!(
        decrypt_tenant_secret(&master_key, &nonce, &tenant_b, "openai", &ct),
        Err(CoreError::InvalidInput { .. })
    ));

    assert!(matches!(
        decrypt_tenant_secret(&master_key, &nonce, &tenant_a, "anthropic", &ct),
        Err(CoreError::InvalidInput { .. })
    ));

    assert_eq!(mask_secret_hint(secret), "sk-...9a2f");
    assert_eq!(mask_secret_hint("short"), "****");
}

#[test]
fn loss_proof_pricing_hard_stop_inflight_overdraft_and_enterprise_grace() {
    let pricing = CreditPricingSchedule::default();
    assert_eq!(pricing.cost_for(MeteredOperation::GatewayCall), 500_000);
    assert_eq!(pricing.cost_for(MeteredOperation::DurableStep), 1_500_000);
    assert_eq!(pricing.cost_for(MeteredOperation::SecurityCheck), 2_500_000);
    assert_eq!(pricing.cost_for(MeteredOperation::SandboxExec), 1_000_000);
    assert_eq!(
        pricing.cost_for(MeteredOperation::SandboxCpuSecond { vcpu_seconds: 10 }),
        500_000
    );
    assert_eq!(
        pricing.cost_for(MeteredOperation::StorageGbDay { milli_gb_days: 500 }),
        2_500_000
    );

    let t0 = OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap();
    let clock = VirtualClock::new(t0);
    let tenant = TenantId::new("startup_a").unwrap();

    let mut acc = TenantCreditAccount {
        tenant_id: tenant,
        balance_nano_usd: 1_000_000_000, // $1.00 (below $5 threshold)
        lifetime_credited_nano_usd: 1_000_000_000,
        lifetime_debited_nano_usd: 0,
        soft_grace_started_at: None,
        grace_hours: 0, // Strict $0.00 hard stop by default
        low_balance_threshold_nano_usd: 5_000_000_000,
        max_inflight_overdraft_nano_usd: DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD,
        enforced: true,
        updated_at: t0,
    };

    let out1 = evaluate_credit_access(&acc, 500_000, clock.now()).expect("allowed");
    assert_eq!(
        out1,
        CreditAccessOutcome::Allowed {
            low_balance_warning: true
        }
    );

    // At $0.00 with grace_hours=0 -> brand-new request hard-stops with 402 TenantCreditsExhausted
    acc.balance_nano_usd = 0;
    assert!(matches!(
        evaluate_credit_access(&acc, 500_000, clock.now()),
        Err(CoreError::TenantCreditsExhausted { .. })
    ));

    // In-flight completion is allowed up to -$0.10 (-100_000_000)
    assert!(evaluate_credit_access_with_mode(&acc, 50_000_000, true, clock.now()).is_ok());
    // Beyond -$0.10 -> rejected even for in-flight
    assert!(matches!(
        evaluate_credit_access_with_mode(&acc, 150_000_000, true, clock.now()),
        Err(CoreError::TenantCreditsExhausted { .. })
    ));

    // Enterprise override with grace_hours=24 still supports 24h soft grace
    acc.grace_hours = 24;
    let out2 = evaluate_credit_access(&acc, 500_000, clock.now()).expect("enterprise grace");
    assert!(matches!(
        out2,
        CreditAccessOutcome::AllowedInGrace {
            started_now: true,
            ..
        }
    ));
    acc.soft_grace_started_at = Some(t0);
    clock.advance(Duration::hours(24));
    assert!(matches!(
        evaluate_credit_access(&acc, 500_000, clock.now()),
        Err(CoreError::TenantCreditsExhausted { .. })
    ));
}

#[test]
fn gstin_validation_and_progressive_tenant_profile_rules() {
    assert_eq!(
        validate_and_normalize_gstin(" 21abcde1234f1z5 ").expect("valid gstin"),
        "21ABCDE1234F1Z5"
    );
    for bad in [
        "21ABCDE1234F1Z",
        "00ABCDE1234F1Z5",
        "25ABCDE1234F1Z5",
        "28ABCDE1234F1Z5",
        "21ABCDE1234F1A5",
        "21123451234F1Z5",
    ] {
        assert!(
            validate_and_normalize_gstin(bad).is_err(),
            "must reject invalid GSTIN {bad}"
        );
    }

    let now = OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap();
    let tid = TenantId::new("u_1234567890ab").unwrap();

    // Individual -> valid with DPDP consent
    let mut prof = TenantProfile {
        tenant_id: tid,
        account_type: AccountType::Individual,
        workspace_name: "Asha Workspace".to_string(),
        display_name: None,
        avatar_url: None,
        notification_preferences: Default::default(),
        workspace_slug: Some("asha-ws".to_string()),
        organization_name: None,
        role_title: Some("founder".to_string()),
        team_size: Some("solo".to_string()),
        compliance_preset: Some("dpdp".to_string()),
        onboarding_completed: true,
        consent: Some(DpdpConsentRecord {
            consent_version: "2026-12-v1".to_string(),
            notice_purposes: vec![
                "account_authentication".to_string(),
                "agent_execution_telemetry".to_string(),
                "billing_and_security_audit".to_string(),
            ],
            consented_at: now,
            actor_email: Some("asha@example.com".to_string()),
            source_ip: Some("127.0.0.1".to_string()),
            withdrawn_at: None,
        }),
        billing: TenantBillingProfile {
            country_code: Some("IN".to_string()),
            ..Default::default()
        },
        deletion_requested_at: None,
        scheduled_purge_at: None,
        updated_at: now,
    };
    assert!(prof.validate().is_ok());

    // onboarding_completed=true without consent or empty notice_purposes -> rejected
    let mut no_consent = prof.clone();
    no_consent.consent = None;
    assert!(no_consent.validate().is_err());

    let mut empty_purposes = prof.clone();
    empty_purposes
        .consent
        .as_mut()
        .unwrap()
        .notice_purposes
        .clear();
    assert!(empty_purposes.validate().is_err());

    let mut bad_slug = prof.clone();
    bad_slug.workspace_slug = Some("-asha-ws".to_string());
    assert!(bad_slug.validate().is_err());

    // Organization without organization_name -> rejected
    prof.account_type = AccountType::Organization;
    assert!(prof.validate().is_err());

    // Upgrade same tenant_id to Organization with organization_name & GSTIN -> valid
    prof.organization_name = Some("Acme FinTech Pvt Ltd".to_string());
    prof.billing.gstin = Some("21ABCDE1234F1Z5".to_string());
    assert!(prof.validate().is_ok());
}

#[test]
fn dpdp_privacy_redaction_confirmation_and_low_balance_alert_rules() {
    let now = OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap();
    let tid = TenantId::new("u_9876543210ab").unwrap();

    assert!(
        validate_workspace_deletion_confirmation(tid.as_str(), Some("acme-ws"), "acme-ws").is_ok()
    );
    assert!(
        validate_workspace_deletion_confirmation(tid.as_str(), Some("acme-ws"), tid.as_str())
            .is_ok()
    );
    assert!(
        validate_workspace_deletion_confirmation(tid.as_str(), Some("acme-ws"), "wrong").is_err()
    );

    let prof = TenantProfile {
        tenant_id: tid,
        account_type: AccountType::Organization,
        workspace_name: "Acme Workspace".to_string(),
        display_name: None,
        avatar_url: None,
        notification_preferences: Default::default(),
        workspace_slug: Some("acme-ws".to_string()),
        organization_name: Some("Acme FinTech Pvt Ltd".to_string()),
        role_title: Some("founder".to_string()),
        team_size: Some("2-10".to_string()),
        compliance_preset: Some("dpdp".to_string()),
        onboarding_completed: true,
        consent: Some(DpdpConsentRecord {
            consent_version: "2026-12-v1".to_string(),
            notice_purposes: vec!["account_authentication".to_string()],
            consented_at: now,
            actor_email: Some("founder@acme.io".to_string()),
            source_ip: Some("203.0.113.1".to_string()),
            withdrawn_at: None,
        }),
        billing: TenantBillingProfile {
            legal_entity_name: Some("Acme FinTech Pvt Ltd".to_string()),
            billing_email: Some("billing@acme.io".to_string()),
            country_code: Some("IN".to_string()),
            state_code: Some("21".to_string()),
            billing_address: Some("123 Secret Street".to_string()),
            phone: Some("+91-99999-99999".to_string()),
            gstin: Some("21ABCDE1234F1Z5".to_string()),
        },
        deletion_requested_at: None,
        scheduled_purge_at: None,
        updated_at: now,
    };

    let redacted = redact_profile_for_deletion(&prof, now);
    assert_eq!(redacted.workspace_name, "Deleted Workspace");
    assert_eq!(redacted.role_title, None);
    assert_eq!(redacted.team_size, None);
    assert_eq!(redacted.billing.phone, None);
    assert_eq!(redacted.billing.billing_address, None);
    assert_eq!(redacted.billing.gstin.as_deref(), Some("21ABCDE1234F1Z5"));
    assert_eq!(redacted.consent.as_ref().unwrap().withdrawn_at, Some(now));
    assert_eq!(redacted.deletion_requested_at, Some(now));
    assert_eq!(redacted.scheduled_purge_at, Some(now + Duration::days(30)));

    let d1 = compute_data_export_digest(b"{\"hello\":\"world\"}");
    assert_eq!(d1.len(), 64);
    assert_eq!(d1, compute_data_export_digest(b"{\"hello\":\"world\"}"));

    let thresh = LOW_BALANCE_WARNING_THRESHOLD_NANO_USD;
    assert_eq!(
        decide_low_balance_alert(3_000_000_000, false, false, false, thresh),
        None
    );
    assert_eq!(
        decide_low_balance_alert(10_000_000_000, true, false, false, thresh),
        None
    );
    assert_eq!(
        decide_low_balance_alert(3_000_000_000, true, false, false, thresh),
        Some(LowBalanceAlertKind::LowBalanceWarning)
    );
    assert_eq!(
        decide_low_balance_alert(3_000_000_000, true, true, false, thresh),
        None
    );
    assert_eq!(
        decide_low_balance_alert(0, true, true, false, thresh),
        Some(LowBalanceAlertKind::BalanceExhausted)
    );
    assert_eq!(decide_low_balance_alert(0, true, true, true, thresh), None);
}

#[test]
fn team_invite_validation_hashing_and_activation_checklist() {
    assert!(validate_team_invite_role(Role::Admin).is_ok());
    assert!(validate_team_invite_role(Role::Operator).is_ok());
    assert!(validate_team_invite_role(Role::Developer).is_ok());
    assert!(validate_team_invite_role(Role::Viewer).is_ok());
    assert!(validate_team_invite_role(Role::Worker).is_err());

    let h1 = hash_invite_token("orb_inv_deadbeef");
    assert_eq!(h1.len(), 64);
    assert_eq!(h1, hash_invite_token("  orb_inv_deadbeef "));

    let now = OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap();
    let invite = TenantInviteRecord {
        invite_id: "inv_1".to_string(),
        tenant_id: TenantId::new("u_org_1").unwrap(),
        email: "dev@acme.io".to_string(),
        role: Role::Developer,
        token_sha256: h1,
        status: TenantInviteStatus::Pending,
        invited_by_email: "founder@acme.io".to_string(),
        expires_at: now + Duration::days(7),
        accepted_at: None,
        created_at: now,
    };

    assert!(evaluate_invite_acceptance(&invite, "DEV@acme.io", now + Duration::hours(1)).is_ok());
    assert!(matches!(
        evaluate_invite_acceptance(&invite, "other@acme.io", now + Duration::hours(1)),
        Err(CoreError::StateAccessDenied { ref reason }) if reason == "INVITE_EMAIL_MISMATCH"
    ));
    assert!(matches!(
        evaluate_invite_acceptance(&invite, "dev@acme.io", now + Duration::days(8)),
        Err(CoreError::InvalidInput { ref reason }) if reason == "INVITE_EXPIRED"
    ));

    let act = TenantActivationStatus::from_flags(true, true, false, true, Some(now));
    assert_eq!(act.completed_steps, 4);
    assert_eq!(act.total_steps, 5);
    assert!(act.first_governed_request_received);
}

#[test]
fn profile_avatar_display_name_and_legacy_serde_defaults() {
    assert!(orbit_core::validate_avatar_url("https://cdn.example.com/avatar.png").is_ok());
    assert!(orbit_core::validate_avatar_url("data:image/webp;base64,UklGRh4AAABXRUJQVlA4").is_ok());
    assert!(orbit_core::validate_avatar_url("data:image/png;base64,iVBORw0KGgo=").is_ok());
    assert!(orbit_core::validate_avatar_url("data:image/jpeg;base64,/9j/4AAQSkZJRg==").is_ok());
    // Spoofed MIME headers (e.g., <svg> or plain text disguised as PNG/JPEG/WebP) MUST be rejected
    assert!(orbit_core::validate_avatar_url("data:image/png;base64,PHN2Zz4=").is_err());
    assert!(orbit_core::validate_avatar_url("data:image/jpeg;base64,PHNjcmlwdD4=").is_err());
    assert!(orbit_core::validate_avatar_url("data:image/webp;base64,iVBORw0KGgo=").is_err());
    assert!(orbit_core::validate_avatar_url("data:image/svg+xml;base64,PHN2Zz4=").is_err());
    assert!(orbit_core::validate_avatar_url("javascript:alert(1)").is_err());
    assert!(orbit_core::validate_avatar_url("http://insecure.example.com/a.png").is_err());
    let oversized = format!("data:image/png;base64,{}", "A".repeat(180_010));
    assert!(orbit_core::validate_avatar_url(&oversized).is_err());

    let legacy_json = r#"{
        "tenant_id": "u_legacy_1",
        "account_type": "individual",
        "workspace_name": "Legacy WS",
        "onboarding_completed": true,
        "consent": {
            "consent_version": "2026-12-v1",
            "notice_purposes": ["account_authentication"],
            "consented_at": "2025-10-17T00:00:00Z"
        },
        "billing": {},
        "updated_at": "2025-10-17T00:00:00Z"
    }"#;
    let parsed: TenantProfile =
        serde_json::from_str(legacy_json).expect("legacy profile deserializes");
    assert_eq!(parsed.display_name, None);
    assert_eq!(parsed.avatar_url, None);
    assert!(parsed.notification_preferences.low_balance_alerts);
    assert!(parsed.notification_preferences.billing_receipts);
    assert!(parsed.notification_preferences.security_key_alerts);
    assert!(!parsed.notification_preferences.weekly_usage_digest);

    let mut invalid_dn = parsed.clone();
    invalid_dn.display_name = Some("<script>alert(1)</script>".to_string());
    assert!(invalid_dn.validate().is_err());

    let mut valid_dn = parsed;
    valid_dn.display_name = Some("Shaurya Verma".to_string());
    valid_dn.avatar_url = Some("https://cdn.example.com/shaurya.webp".to_string());
    assert!(valid_dn.validate().is_ok());
}
