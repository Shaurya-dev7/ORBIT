use orbit_core::{
    evaluate_drift, evaluate_promotion_eligibility, evaluate_schedule_dispatch,
    should_trigger_audit_probe, wilson_lower_bound_95, ActionRiskClass, AutonomyGovernanceConfig,
    ContentDigest, CoreError, EvidenceOutcomeSample, ScheduleDispatchVerdict, ScheduleId,
    TrustTier,
};
use time::OffsetDateTime;
use uuid::Uuid;

fn digest(ch: char) -> ContentDigest {
    ContentDigest::new(std::iter::repeat_n(ch, 64).collect::<String>()).unwrap()
}

fn samples(n_ok: usize, n_fail: usize, sec_fault: bool) -> Vec<EvidenceOutcomeSample> {
    let now = OffsetDateTime::UNIX_EPOCH;
    let mut out = Vec::new();
    for _ in 0..n_ok {
        out.push(EvidenceOutcomeSample {
            passed: true,
            security_or_tamper_fault: false,
            human_overridden: false,
            recorded_at: now,
        });
    }
    for _ in 0..n_fail {
        out.push(EvidenceOutcomeSample {
            passed: false,
            security_or_tamper_fault: sec_fault,
            human_overridden: false,
            recorded_at: now,
        });
    }
    out
}

#[test]
fn wilson_95_lcb_values_and_monotonicity() {
    assert_eq!(wilson_lower_bound_95(0, 0), 0.0);
    let w30 = wilson_lower_bound_95(30, 30);
    let w100 = wilson_lower_bound_95(95, 100);
    assert!((0.88..0.895).contains(&w30), "w30={w30}");
    assert!((0.88..0.895).contains(&w100), "w100={w100}");
    assert!(wilson_lower_bound_95(90, 100) < wilson_lower_bound_95(95, 100));
}

#[test]
fn irreversible_wide_hard_capped_below_scheduled() {
    let cfg = AutonomyGovernanceConfig::default();
    let res = evaluate_promotion_eligibility(
        "active",
        true,
        TrustTier::Assisted,
        TrustTier::Scheduled,
        ActionRiskClass::IrreversibleWide,
        &samples(50, 0, false),
        &cfg,
    );
    assert!(matches!(
        res,
        Err(CoreError::AutonomyHardCapViolation { .. })
    ));
}

#[test]
fn stage_b_requires_baseline_and_always_requires_human_approval() {
    let cfg = AutonomyGovernanceConfig {
        statistical_governance_enabled: true,
        min_baseline_evidence_count: 30,
        ..AutonomyGovernanceConfig::default()
    };
    let low = evaluate_promotion_eligibility(
        "active",
        true,
        TrustTier::Manual,
        TrustTier::Assisted,
        ActionRiskClass::ReversibleNarrow,
        &samples(5, 0, false),
        &cfg,
    )
    .unwrap();
    assert!(!low.eligible);
    assert!(low.requires_human_approval);
    assert_eq!(low.stage, "stage_b_statistical");

    let ok = evaluate_promotion_eligibility(
        "active",
        true,
        TrustTier::Manual,
        TrustTier::Assisted,
        ActionRiskClass::ReversibleNarrow,
        &samples(30, 0, false),
        &cfg,
    )
    .unwrap();
    assert!(ok.eligible);
    assert!(ok.requires_human_approval);
}

#[test]
fn drift_catches_zero_tolerance_fault_and_cusum_degradation() {
    let cfg = AutonomyGovernanceConfig::default();
    let sec = evaluate_drift(&samples(10, 1, true), &cfg);
    assert!(sec.drifted);
    assert!(sec.zero_tolerance_fault);

    let deg = evaluate_drift(&samples(15, 5, false), &cfg);
    assert!(deg.drifted);
    assert!(!deg.zero_tolerance_fault);
}

#[test]
fn audit_probe_rate_and_schedule_dispatch_guard() {
    let d = digest('a');
    let sid = ScheduleId::from_uuid(Uuid::from_u128(7));
    let mut hits = 0usize;
    for seq in 0..1_000 {
        if should_trigger_audit_probe(&d, sid, seq, 1_000) {
            hits += 1;
        }
    }
    assert!((70..=130).contains(&hits), "hits={hits}");

    let blocked = evaluate_schedule_dispatch(
        "active",
        &d,
        &digest('b'),
        true,
        ActionRiskClass::ReversibleNarrow,
        TrustTier::Scheduled,
        sid,
        1,
        1_000,
    );
    assert!(matches!(
        blocked,
        ScheduleDispatchVerdict::Blocked { error_code, .. }
            if error_code == "SCHEDULE_CARD_DIGEST_DRIFTED"
    ));
}
