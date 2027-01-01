use std::sync::{Arc, Mutex};

use orbit_core::{
    AimdConfig, DispatchPermit, ParsedRateLimitHint, ProviderCooldownNotification,
    ProviderHealthConfig, UpstreamErrorKind,
};
use orbit_gateway::ProviderHealthRegistry;
use time::{Duration, OffsetDateTime};

#[test]
fn probe_lease_releases_on_caller_fault_and_drop_without_deadlock() {
    let reg = ProviderHealthRegistry::new(ProviderHealthConfig {
        failure_threshold_to_open: 1,
        base_cooldown_secs: 5,
        ..ProviderHealthConfig::default()
    });
    let t0 = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_700_000_000);

    // Trip provider to Open.
    let g0 = reg.try_acquire("prov-a", t0).expect("initial permit");
    let _ = g0.finish_failure(
        UpstreamErrorKind::ServerTransient,
        &ParsedRateLimitHint::default(),
        t0,
    );
    assert!(matches!(
        reg.try_acquire("prov-a", t0 + Duration::seconds(1)),
        Err(DispatchPermit::BlockedCooldown { .. })
    ));

    // Advance clock to HalfOpen and simulate CallerFault (4xx).
    let t1 = t0 + Duration::seconds(10);
    let lease1 = reg
        .try_acquire_probe_lease("prov-a", t1)
        .expect("probe lease 1");
    let limit_before = reg.aimd_limit("prov-a");
    lease1.record_caller_fault();
    assert_eq!(reg.aimd_limit("prov-a"), limit_before);
    assert_eq!(
        reg.snapshot_provider("prov-a", t1).circuit_state,
        "half_open"
    );

    // Next request immediately gets a HalfOpen probe and drops without settling (cancel/panic).
    {
        let _dropped = reg
            .try_acquire_probe_lease("prov-a", t1)
            .expect("probe lease 2");
    }

    // Still immediately allowed to probe — zero deadlock!
    let lease3 = reg
        .try_acquire_probe_lease("prov-a", t1)
        .expect("probe lease 3");
    let _ = lease3.record_success(12.0, &ParsedRateLimitHint::default(), t1);
    assert_eq!(reg.snapshot_provider("prov-a", t1).circuit_state, "closed");
}

#[test]
fn proactive_zero_remaining_200_broadcasts_typed_notification_and_clamps_aimd() {
    let reg =
        ProviderHealthRegistry::with_instance_id("replica-1", ProviderHealthConfig::default())
            .with_aimd_config(AimdConfig {
                min_limit: 1,
                initial_limit: 8,
                max_limit: 16,
                additive_step: 1,
                multiplicative_beta: 0.5,
                low_remaining_threshold: 2,
            });
    let captured: Arc<Mutex<Vec<ProviderCooldownNotification>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured);
    reg.set_cooldown_notification_publisher(Arc::new(move |n| {
        cap_clone.lock().unwrap().push(n);
    }));

    let t0 = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_700_000_000);
    let g = reg.try_acquire("groq", t0).expect("acquire");
    let hdrs = ParsedRateLimitHint {
        remaining_requests: Some(0),
        reset_after_secs: Some(2),
        ..ParsedRateLimitHint::default()
    };
    let tr = g
        .finish_success(42.0, &hdrs, t0)
        .expect("proactive open transition");
    assert_eq!(tr.cooldown_secs, Some(2));
    assert_eq!(reg.aimd_limit("groq"), 1);

    let emitted = captured.lock().unwrap();
    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].provider_id, "groq");
    assert_eq!(emitted[0].source_replica_id.as_deref(), Some("replica-1"));
    let json = serde_json::to_string(&emitted[0]).unwrap();
    assert!(!json.contains("Some("));
    assert!(ProviderCooldownNotification::parse_json(&json).is_some());
}

#[test]
fn aimd_inflight_slot_guard_auto_releases_on_drop() {
    let reg =
        ProviderHealthRegistry::new(ProviderHealthConfig::default()).with_aimd_config(AimdConfig {
            min_limit: 1,
            initial_limit: 1,
            max_limit: 4,
            additive_step: 1,
            multiplicative_beta: 0.5,
            low_remaining_threshold: 1,
        });
    {
        let _s1 = reg.try_acquire_aimd_slot("openai").expect("slot 1");
        assert!(reg.try_acquire_aimd_slot("openai").is_none());
    }
    assert!(reg.try_acquire_aimd_slot("openai").is_some());
}
