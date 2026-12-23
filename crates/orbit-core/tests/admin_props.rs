use orbit_core::{
    build_offline_keygen_commands, classify_vps_vitals, compute_admin_audit_hash,
    inr_paise_to_nano_usd, usd_cents_to_nano_usd, validate_admin_reason,
    validate_enterprise_lead_submission, verify_admin_audit_chain, AdminAuditEntry,
    CreditMeteringScheduleOverride, LicenseCommandSpec, ModelPricingOverride, PlatformKillSwitches,
    PlatformRateOverrides, PlatformSettings, PublicSiteConfig, SignupMode, SiteAnnouncementBanner,
    VpsWatchdogStatus, ADMIN_AUDIT_GENESIS_HASH,
};
use serde_json::json;
use time::OffsetDateTime;

fn mk_entry(
    seq_id: i64,
    prev_hash: &str,
    actor: &str,
    action: &str,
    reason: &str,
    after_json: Option<serde_json::Value>,
    now: OffsetDateTime,
) -> AdminAuditEntry {
    let entry_id = format!("aud_{seq_id}");
    let entry_hash = compute_admin_audit_hash(
        prev_hash,
        seq_id,
        &entry_id,
        actor,
        Some("127.0.0.1"),
        action,
        Some("tenant_a"),
        Some("status"),
        reason,
        None,
        after_json.as_ref(),
        now,
    );
    AdminAuditEntry {
        seq_id,
        entry_id,
        actor: actor.to_string(),
        actor_ip: Some("127.0.0.1".to_string()),
        action: action.to_string(),
        target_tenant_id: Some("tenant_a".to_string()),
        target_resource: Some("status".to_string()),
        reason: reason.to_string(),
        before_json: None,
        after_json,
        prev_hash: prev_hash.to_string(),
        entry_hash,
        created_at: now,
    }
}

#[test]
fn admin_audit_chain_verifies_valid_and_detects_any_1_byte_tamper() {
    let now = OffsetDateTime::from_unix_timestamp(1_760_000_000).expect("valid ts");
    let e1 = mk_entry(
        1,
        ADMIN_AUDIT_GENESIS_HASH,
        "admin@default",
        "tenant.suspend",
        "Abuse investigation ticket #42",
        Some(json!({"status": "suspended"})),
        now,
    );
    let e2 = mk_entry(
        2,
        &e1.entry_hash,
        "admin@default",
        "tenant.restore",
        "Cleared after verification",
        Some(json!({"status": "active"})),
        now,
    );
    let chain = vec![e1.clone(), e2.clone()];
    assert!(verify_admin_audit_chain(&chain).is_ok());

    // Tamper reason
    let mut bad_reason = chain.clone();
    bad_reason[0].reason.push('!');
    assert!(verify_admin_audit_chain(&bad_reason).is_err());

    // Tamper actor
    let mut bad_actor = chain.clone();
    bad_actor[1].actor = "attacker@evil".to_string();
    assert!(verify_admin_audit_chain(&bad_actor).is_err());

    // Tamper after_json
    let mut bad_after = chain.clone();
    bad_after[0].after_json = Some(json!({"status": "active"}));
    assert!(verify_admin_audit_chain(&bad_after).is_err());

    // Tamper prev_hash
    let mut bad_prev = chain.clone();
    bad_prev[1].prev_hash = "deadbeef".to_string();
    assert!(verify_admin_audit_chain(&bad_prev).is_err());

    // Non-genesis first seq_id=1
    let mut bad_genesis = chain;
    bad_genesis[0].prev_hash = "NOT_GENESIS".to_string();
    assert!(verify_admin_audit_chain(&bad_genesis).is_err());
}

#[test]
fn validate_admin_reason_rejects_empty_whitespace_and_overlong() {
    assert!(validate_admin_reason("").is_err());
    assert!(validate_admin_reason("   ").is_err());
    assert!(validate_admin_reason("ab").is_err());
    let overlong = "x".repeat(501);
    assert!(validate_admin_reason(&overlong).is_err());

    assert_eq!(
        validate_admin_reason("  Grant 14-day pilot  ").expect("valid"),
        "Grant 14-day pilot"
    );
}

#[test]
fn platform_settings_validation_and_public_projection() {
    let now = OffsetDateTime::from_unix_timestamp(1_760_000_000).expect("valid ts");
    let mut settings = PlatformSettings::default_at(now);
    assert!(settings.validate().is_ok());

    settings.inr_per_usd_rate_millis = 0;
    assert!(settings.validate().is_err());
    settings.inr_per_usd_rate_millis = -100;
    assert!(settings.validate().is_err());
    settings.inr_per_usd_rate_millis = 93_100;

    settings.starter_grant_nano_usd = -1;
    assert!(settings.validate().is_err());
    settings.starter_grant_nano_usd = 5_000_000_000;

    settings.signup_mode = SignupMode::Waitlist;
    settings.announcement_banner = Some(SiteAnnouncementBanner {
        enabled: true,
        message: "Scheduled maintenance Sunday 02:00 UTC".to_string(),
        level: "info".to_string(),
        cta_label: Some("Status".to_string()),
        cta_url: Some("https://status.orbit.example.com".to_string()),
    });
    assert!(settings.validate().is_ok());

    let pub_cfg = PublicSiteConfig::from(&settings);
    assert_eq!(pub_cfg.signup_mode, SignupMode::Waitlist);
    assert!(pub_cfg
        .announcement_banner
        .as_ref()
        .is_some_and(|b| b.enabled));

    // Overlong banner rejected
    settings.announcement_banner = Some(SiteAnnouncementBanner {
        enabled: true,
        message: "a".repeat(281),
        level: "info".to_string(),
        cta_label: None,
        cta_url: None,
    });
    assert!(settings.validate().is_err());
}

#[test]
fn kill_switches_rate_overrides_and_vps_vitals_classifier() {
    let now = OffsetDateTime::from_unix_timestamp(1_760_000_000).expect("valid ts");
    let mut ks = PlatformKillSwitches::default_at(now);
    assert!(ks.validate().is_ok());
    ks.drain_reason = Some("x".repeat(281));
    assert!(ks.validate().is_err());
    ks.drain_reason = Some("Planned DB maintenance".to_string());
    assert!(ks.validate().is_ok());

    let mut ro = PlatformRateOverrides::default_at(now);
    assert!(ro.validate().is_ok());
    ro.credit_schedule = Some(CreditMeteringScheduleOverride {
        gateway_call_nano_usd: Some(-1),
        ..Default::default()
    });
    assert!(ro.validate().is_err());

    ro.credit_schedule = Some(CreditMeteringScheduleOverride {
        gateway_call_nano_usd: Some(600_000),
        ..Default::default()
    });
    ro.model_pricing_overrides = vec![ModelPricingOverride {
        provider_id: "openai".to_string(),
        model_id: "gpt-4o-mini".to_string(),
        input_nano_usd_per_token: -5,
        output_nano_usd_per_token: 600,
    }];
    assert!(ro.validate().is_err());
    ro.model_pricing_overrides[0].input_nano_usd_per_token = 120;
    assert!(ro.validate().is_ok());

    // VPS vitals boundary checks
    assert_eq!(
        classify_vps_vitals(19.9, 19.9, 40.0),
        VpsWatchdogStatus::AtRiskIdle
    );
    assert_eq!(
        classify_vps_vitals(20.0, 19.9, 40.0),
        VpsWatchdogStatus::Healthy
    );
    assert_eq!(
        classify_vps_vitals(10.0, 20.0, 40.0),
        VpsWatchdogStatus::Healthy
    );
    assert_eq!(
        classify_vps_vitals(85.0, 30.0, 40.0),
        VpsWatchdogStatus::ResourcePressure
    );
    assert_eq!(
        classify_vps_vitals(10.0, 85.0, 40.0),
        VpsWatchdogStatus::ResourcePressure
    );
    assert_eq!(
        classify_vps_vitals(10.0, 10.0, 85.0),
        VpsWatchdogStatus::ResourcePressure
    );
}

#[test]
fn inr_and_usd_exact_integer_conversions() {
    assert_eq!(
        inr_paise_to_nano_usd(200_000, 92_830).expect("valid"),
        21_544_759_237
    );
    assert!(inr_paise_to_nano_usd(0, 92_830).is_err());
    assert!(inr_paise_to_nano_usd(200_000, 0).is_err());
    assert!(inr_paise_to_nano_usd(-100, 92_830).is_err());
    assert_eq!(usd_cents_to_nano_usd(2500).expect("valid"), 25_000_000_000);
    assert!(usd_cents_to_nano_usd(0).is_err());
}

#[test]
fn enterprise_lead_validation_enforces_email_and_lengths() {
    assert!(validate_enterprise_lead_submission(
        "Acme Corp",
        "Jane Doe",
        "jane@acme.io",
        &["SOC2".to_string(), "HIPAA".to_string()],
        Some("Need VPC pilot"),
    )
    .is_ok());

    assert!(validate_enterprise_lead_submission("", "Jane", "jane@acme.io", &[], None).is_err());
    assert!(
        validate_enterprise_lead_submission("Acme", "Jane", "not-an-email", &[], None).is_err()
    );
    assert!(
        validate_enterprise_lead_submission("Acme", "Jane", "jane@localhost", &[], None).is_err()
    );
    assert!(validate_enterprise_lead_submission(
        "Acme",
        "Jane",
        "jane@acme.io",
        &[],
        Some(&"x".repeat(2001)),
    )
    .is_err());
}

#[test]
fn offline_keygen_command_builder_formats_and_blocks_shell_injection() {
    let cmds = build_offline_keygen_commands(&LicenseCommandSpec {
        kid: "k1".to_string(),
        subject: "Acme FinTech Pilot".to_string(),
        tier: "startup".to_string(),
        days: 14,
        grace_hours: 24,
        max_tenants: Some(3),
        max_concurrent_tasks: Some(100),
        features: vec!["byok".to_string(), "sandbox".to_string()],
        deployment_binding: Some("acme.internal".to_string()),
        max_orbit_version: Some("1.99.99".to_string()),
    })
    .expect("valid spec");

    assert!(cmds.powershell.contains("orbit-keygen.exe issue"));
    assert!(cmds.powershell.contains("--kid k1"));
    assert!(cmds.powershell.contains("--subject 'Acme FinTech Pilot'"));
    assert!(cmds.powershell.contains("--days 14"));
    assert!(cmds.powershell.contains("--grace-hours 24"));
    assert!(cmds.powershell.contains("--max-tenants 3"));
    assert!(cmds.powershell.contains("--max-concurrent-tasks 100"));
    assert!(cmds.powershell.contains("--features byok,sandbox"));
    assert!(cmds.bash.contains("orbit-keygen issue"));

    for bad in ["Acme $(whoami)", "Acme `id`", "Acme\nrm -rf /", "Acme; ls"] {
        assert!(
            build_offline_keygen_commands(&LicenseCommandSpec {
                kid: "k1".to_string(),
                subject: bad.to_string(),
                tier: "startup".to_string(),
                days: 14,
                grace_hours: 0,
                max_tenants: None,
                max_concurrent_tasks: None,
                features: vec![],
                deployment_binding: None,
                max_orbit_version: None,
            })
            .is_err(),
            "must reject shell injection payload {bad:?}"
        );
    }
}
