use orbit_core::{
    evaluate_soft_budget_downgrade, AimdConfig, AimdLimiterState, BudgetLimits, CircuitState,
    DispatchPermit, NanoUsd, ParsedRateLimitHint, ProviderCooldownNotification,
    ProviderHealthConfig, ProviderHealthState, SoftBudgetDecision, UpstreamErrorKind,
};
use time::{Duration, OffsetDateTime};

#[test]
fn aimd_concurrency_adapts_cleanly_and_ignores_caller_faults() {
    let mut aimd = AimdLimiterState::new(AimdConfig {
        min_limit: 1,
        initial_limit: 8,
        max_limit: 10,
        additive_step: 1,
        multiplicative_beta: 0.5,
        low_remaining_threshold: 2,
    });
    assert_eq!(aimd.current_limit(), 8);

    aimd.on_rate_limited();
    assert_eq!(aimd.current_limit(), 4);

    aimd.on_rate_limited();
    assert_eq!(aimd.current_limit(), 2);

    // Caller 4xx fault MUST be a NO-OP.
    aimd.on_caller_fault();
    assert_eq!(aimd.current_limit(), 2);

    // Low remaining holds steady instead of ramping into a 429.
    assert!(!aimd.on_success(Some(2)));
    assert_eq!(aimd.current_limit(), 2);

    // Normal successes ramp additively up to max_limit.
    for expected in 3..=10 {
        assert!(!aimd.on_success(None));
        assert_eq!(aimd.current_limit(), expected);
    }
    assert!(!aimd.on_success(None));
    assert_eq!(aimd.current_limit(), 10);

    // Remaining == 0 clamps down to min_limit and signals proactive cooldown.
    assert!(aimd.on_success(Some(0)));
    assert_eq!(aimd.current_limit(), 1);

    // Transient overload also applies multiplicative decrease floored at min_limit.
    aimd.on_transient_overload();
    assert_eq!(aimd.current_limit(), 1);
}

#[test]
fn half_open_release_probe_without_outcome_prevents_deadlock() {
    let cfg = ProviderHealthConfig {
        failure_threshold_to_open: 1,
        base_cooldown_secs: 5,
        ..ProviderHealthConfig::default()
    };
    let mut st = ProviderHealthState::new("test-prov", &cfg);
    let t0 = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_700_000_000);

    let _ = st.record_failure(
        UpstreamErrorKind::ServerTransient,
        &ParsedRateLimitHint::default(),
        &cfg,
        t0,
    );
    assert!(matches!(st.circuit, CircuitState::Open { .. }));

    let t1 = t0 + Duration::seconds(10);
    let (permit, token) = st.try_acquire_dispatch_with_token(t1);
    assert_eq!(permit, DispatchPermit::HalfOpenProbe);
    assert!(token.is_some());

    // While probe is in flight, a second request is blocked.
    assert_eq!(
        st.try_acquire_dispatch(t1),
        DispatchPermit::BlockedProbeInFlight
    );

    // Releasing without outcome clears probe_in_flight without adding failures.
    let failures_before = st.total_failures;
    st.release_probe_without_outcome(token, t1);
    assert_eq!(st.total_failures, failures_before);
    assert_eq!(st.in_flight, 0);

    // Next request immediately gets a probe slot.
    assert_eq!(st.try_acquire_dispatch(t1), DispatchPermit::HalfOpenProbe);
}

#[test]
fn cooldown_notification_round_trip_and_malformed_ignored() {
    let notif = ProviderCooldownNotification {
        provider_id: "groq".to_string(),
        cooldown_until_unix_ms: 1_700_000_005_000,
        reason: "rate_limited".to_string(),
        source_replica_id: Some("replica-a".to_string()),
    };
    let json = serde_json::to_string(&notif).expect("serialize");
    assert!(!json.contains("Some("), "must not double-wrap Option");
    let parsed = ProviderCooldownNotification::parse_json(&json).expect("deserialize");
    assert_eq!(parsed, notif);

    assert!(ProviderCooldownNotification::parse_json("not json").is_none());
    assert!(ProviderCooldownNotification::parse_json("Some({\"provider_id\":\"groq\"})").is_none());
    assert!(ProviderCooldownNotification::parse_json(
        "{\"provider_id\":\"\",\"cooldown_until_unix_ms\":1,\"reason\":\"x\"}"
    )
    .is_none());
}

#[test]
fn soft_budget_downgrade_and_hard_cap_wall() {
    assert_eq!(
        evaluate_soft_budget_downgrade(500, 1000, "premium-mock", Some(0.70), Some("economy-mock")),
        SoftBudgetDecision::KeepRequested
    );
    assert_eq!(
        evaluate_soft_budget_downgrade(700, 1000, "premium-mock", Some(0.70), Some("economy-mock")),
        SoftBudgetDecision::DowngradeTo("economy-mock".to_string())
    );
    assert_eq!(
        evaluate_soft_budget_downgrade(850, 1000, "economy-mock", Some(0.70), Some("economy-mock")),
        SoftBudgetDecision::KeepRequested
    );
    assert_eq!(
        evaluate_soft_budget_downgrade(
            1000,
            1000,
            "premium-mock",
            Some(0.70),
            Some("economy-mock")
        ),
        SoftBudgetDecision::HardLimitExceeded
    );

    let bad = BudgetLimits {
        cost_nano_usd: Some(NanoUsd::try_from_u64(1000).unwrap()),
        soft_downgrade_ratio: Some(1.2),
        soft_downgrade_model_id: Some("economy-mock".to_string()),
        ..BudgetLimits::default()
    };
    assert!(bad.validate().is_err());

    let ok = BudgetLimits {
        cost_nano_usd: Some(NanoUsd::try_from_u64(1000).unwrap()),
        soft_downgrade_ratio: Some(0.7),
        soft_downgrade_model_id: Some("economy-mock".to_string()),
        ..BudgetLimits::default()
    };
    assert!(ok.validate().is_ok());
}
