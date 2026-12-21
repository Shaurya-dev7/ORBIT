//! Unit and property-based tests for `orbit-core` Atomic Nested Budgets and Capability Attenuation.

use orbit_core::{
    BudgetDelta, BudgetDimension, BudgetHierarchy, BudgetLimits, BudgetScope, BudgetThresholds,
    BudgetTier, Capability, CapabilityGrant, CapabilitySet, CoreError, GrantId, NanoUsd,
    ReservationId, ThresholdCrossed, ThresholdKind, WildcardPolicy, MAX_SAFE_BUDGET_UNITS,
};
use proptest::prelude::*;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

fn ts(secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000 + secs).expect("valid timestamp")
}

fn res_id(n: u128) -> ReservationId {
    ReservationId::from_uuid(Uuid::from_u128(n))
}

fn grant_id(n: u128) -> GrantId {
    GrantId::from_uuid(Uuid::from_u128(n))
}

fn mk_hierarchy(
    fleet_usd: u64,
    workflow_usd: u64,
    task_usd: u64,
    thresholds: BudgetThresholds,
) -> BudgetHierarchy {
    let fleet = BudgetTier::new(
        BudgetScope::Fleet,
        BudgetLimits {
            cost_nano_usd: Some(NanoUsd::try_from_u64(fleet_usd).unwrap()),
            ..Default::default()
        },
        thresholds,
    )
    .unwrap();
    let workflow = BudgetTier::new(
        BudgetScope::Workflow,
        BudgetLimits {
            cost_nano_usd: Some(NanoUsd::try_from_u64(workflow_usd).unwrap()),
            ..Default::default()
        },
        thresholds,
    )
    .unwrap();
    let task = BudgetTier::new(
        BudgetScope::Task,
        BudgetLimits {
            cost_nano_usd: Some(NanoUsd::try_from_u64(task_usd).unwrap()),
            ..Default::default()
        },
        thresholds,
    )
    .unwrap();
    BudgetHierarchy::new(fleet, workflow, task).unwrap()
}

fn usd_delta(nano: u64, calls: u64) -> BudgetDelta {
    BudgetDelta {
        cost_nano_usd: NanoUsd::try_from_u64(nano).unwrap(),
        model_calls: calls,
        ..BudgetDelta::ZERO
    }
}

#[test]
fn nano_usd_rejects_above_i64_max() {
    assert!(NanoUsd::try_from_u64(MAX_SAFE_BUDGET_UNITS).is_ok());
    let err = NanoUsd::try_from_u64(MAX_SAFE_BUDGET_UNITS + 1).unwrap_err();
    assert_eq!(err.code(), "BUDGET_OVERFLOW");
    assert!(!err.is_retryable());
}

#[test]
fn atomic_reserve_mutates_zero_tiers_on_parent_failure() {
    // Task allows 500, Workflow allows 500, Fleet only allows 100.
    let mut h = mk_hierarchy(100, 500, 500, BudgetThresholds::default());
    let before = h.clone();

    let err = h.reserve(res_id(1), usd_delta(200, 1)).unwrap_err();
    assert_eq!(
        err,
        CoreError::BudgetExceeded {
            scope: BudgetScope::Fleet,
            dimension: BudgetDimension::CostNanoUsd,
            requested: 200,
            available: 100,
        }
    );
    assert_eq!(h, before, "failed reserve must mutate zero tiers");
}

#[test]
fn duplicate_reservation_id_is_rejected() {
    let mut h = mk_hierarchy(1_000, 1_000, 1_000, BudgetThresholds::default());
    h.reserve(res_id(1), usd_delta(100, 1)).unwrap();

    let err = h.reserve(res_id(1), usd_delta(50, 1)).unwrap_err();
    assert_eq!(err.code(), "BUDGET_RESERVATION_MISMATCH");
}

#[test]
fn settle_tracks_refund_and_provider_overage_and_emits_thresholds_once() {
    let thresholds = BudgetThresholds::new(Some(70), Some(85), Some(100)).unwrap();
    let mut h = mk_hierarchy(1_000, 1_000, 100, thresholds);

    // Reserve 50, settle 75 -> 25 overage, crosses 70% warn on Task once.
    h.reserve(res_id(1), usd_delta(50, 1)).unwrap();
    let report1 = h.settle(res_id(1), usd_delta(75, 1)).unwrap();
    assert_eq!(report1.overage.cost_nano_usd.as_u64(), 25);
    assert_eq!(report1.refunded.cost_nano_usd.as_u64(), 0);
    assert!(report1.threshold_events.contains(&ThresholdCrossed {
        scope: BudgetScope::Task,
        dimension: BudgetDimension::CostNanoUsd,
        kind: ThresholdKind::Warn,
        pct: 75,
    }));

    // Reserve 20, settle 15 -> 10 refunded, total task spent = 90 -> crosses RestrictExpensiveModels (85%)
    // Warn (70%) MUST NOT re-fire.
    h.reserve(res_id(2), usd_delta(20, 1)).unwrap();
    let report2 = h.settle(res_id(2), usd_delta(15, 1)).unwrap();
    assert_eq!(report2.refunded.cost_nano_usd.as_u64(), 5);
    assert_eq!(report2.overage.cost_nano_usd.as_u64(), 0);
    assert!(!report2
        .threshold_events
        .iter()
        .any(|e| e.scope == BudgetScope::Task && e.kind == ThresholdKind::Warn));
    assert!(report2.threshold_events.contains(&ThresholdCrossed {
        scope: BudgetScope::Task,
        dimension: BudgetDimension::CostNanoUsd,
        kind: ThresholdKind::RestrictExpensiveModels,
        pct: 90,
    }));
}

#[test]
fn release_refunds_full_reservation() {
    let mut h = mk_hierarchy(1_000, 500, 200, BudgetThresholds::default());
    h.reserve(res_id(1), usd_delta(150, 2)).unwrap();
    let released = h.release(res_id(1)).unwrap();
    assert_eq!(released.cost_nano_usd.as_u64(), 150);
    assert_eq!(h.task.reserved, BudgetDelta::ZERO);
    assert_eq!(h.workflow.reserved, BudgetDelta::ZERO);
    assert_eq!(h.fleet.reserved, BudgetDelta::ZERO);
    assert!(h.active_reservations.is_empty());
}

#[test]
fn capability_normalization_rejects_hazards_and_broad_wildcards() {
    // Broad wildcards denied by default
    assert!(Capability::llm("*", WildcardPolicy::Deny).is_err());
    assert!(Capability::fs_read("/*", WildcardPolicy::Deny).is_err());
    assert!(Capability::net_egress("*", WildcardPolicy::Deny).is_err());
    assert!(Capability::state_read("*", WildcardPolicy::Deny).is_err());
    assert!(Capability::mcp_tool("github", "*", WildcardPolicy::Deny).is_err());

    // Opt-in allows broad wildcards
    assert!(Capability::llm("*", WildcardPolicy::AllowExplicit).is_ok());
    assert!(Capability::fs_read("/*", WildcardPolicy::AllowExplicit).is_ok());

    // Traversal & hazard strings always rejected even with AllowExplicit
    for bad in [
        "",
        "/invoices/../secret",
        "/invoices/./a.pdf",
        "/invoices\\secret",
        "/invoices/%2e%2e/secret",
        "/invoices/%2E%2E/secret",
        "/invoices/%2fsecret",
        "/invoices/a\0b",
        "relative/path",
        "/invoices//a.pdf",
    ] {
        assert!(
            Capability::fs_read(bad, WildcardPolicy::AllowExplicit).is_err(),
            "expected '{bad}' to be rejected"
        );
    }

    // Segment boundary checks
    let fs_grant = Capability::fs_read("/invoices/*", WildcardPolicy::Deny).unwrap();
    let fs_ok = Capability::fs_read("/invoices/2026/a.pdf", WildcardPolicy::Deny).unwrap();
    let fs_sibling = Capability::fs_read("/invoices_secret/a.pdf", WildcardPolicy::Deny).unwrap();
    assert!(fs_grant.subsumes(&fs_ok));
    assert!(!fs_grant.subsumes(&fs_sibling));

    let ns_grant = Capability::state_read("wf.research.*", WildcardPolicy::Deny).unwrap();
    let ns_ok = Capability::state_read("wf.research.notes", WildcardPolicy::Deny).unwrap();
    let ns_sibling =
        Capability::state_read("wf.research_admin.secrets", WildcardPolicy::Deny).unwrap();
    assert!(ns_grant.subsumes(&ns_ok));
    assert!(!ns_grant.subsumes(&ns_sibling));
}

#[test]
fn capability_authorize_expiry_and_live_revocation() {
    let now = ts(100);
    let mut set = CapabilitySet::new();
    let gid = grant_id(1);
    set.insert(CapabilityGrant {
        id: gid,
        capability: Capability::fs_read("/invoices/*", WildcardPolicy::Deny).unwrap(),
        expires_at: ts(200),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();

    let req = Capability::fs_read("/invoices/a.pdf", WildcardPolicy::Deny).unwrap();
    assert!(set.authorize(&req, now).is_allowed());

    // Expired at now == expires_at
    assert!(!set.authorize(&req, ts(200)).is_allowed());

    // Live revocation
    set.revoke(gid).unwrap();
    let decision = set.authorize(&req, now);
    assert!(!decision.is_allowed());
}

#[test]
fn capability_delegation_enforces_attenuation_and_expiry() {
    let now = ts(100);
    let mut parent = CapabilitySet::new();
    parent
        .insert(CapabilityGrant {
            id: grant_id(1),
            capability: Capability::fs_read("/invoices/*", WildcardPolicy::Deny).unwrap(),
            expires_at: ts(500),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();

    // Valid attenuated child
    let child_ok = parent
        .delegate(
            &[(
                grant_id(2),
                Capability::fs_read("/invoices/2026/*", WildcardPolicy::Deny).unwrap(),
            )],
            ts(400),
            now,
        )
        .unwrap();
    assert!(child_ok
        .authorize(
            &Capability::fs_read("/invoices/2026/a.pdf", WildcardPolicy::Deny).unwrap(),
            now,
        )
        .is_allowed());

    // Escalation: FsWrite from FsRead
    let err_write = parent
        .delegate(
            &[(
                grant_id(3),
                Capability::fs_write("/invoices/2026/*", WildcardPolicy::Deny).unwrap(),
            )],
            ts(400),
            now,
        )
        .unwrap_err();
    assert_eq!(err_write.code(), "CAPABILITY_ESCALATION");

    // Escalation: broader path
    let err_broader = parent
        .delegate(
            &[(
                grant_id(4),
                Capability::fs_read("/other/*", WildcardPolicy::Deny).unwrap(),
            )],
            ts(400),
            now,
        )
        .unwrap_err();
    assert_eq!(err_broader.code(), "CAPABILITY_ESCALATION");

    // Escalation: child expires after parent
    let err_expiry = parent
        .delegate(
            &[(
                grant_id(5),
                Capability::fs_read("/invoices/2026/*", WildcardPolicy::Deny).unwrap(),
            )],
            ts(501),
            now,
        )
        .unwrap_err();
    assert_eq!(err_expiry.code(), "CAPABILITY_ESCALATION");
}

#[derive(Debug, Clone)]
enum BudgetOp {
    Reserve { id: u128, est: u64 },
    Settle { id: u128, actual: u64 },
    Release { id: u128 },
}

fn arb_budget_ops() -> impl Strategy<Value = Vec<BudgetOp>> {
    prop::collection::vec(
        prop_oneof![
            (1u128..20, 0u64..400).prop_map(|(id, est)| BudgetOp::Reserve { id, est }),
            (1u128..20, 0u64..400).prop_map(|(id, actual)| BudgetOp::Settle { id, actual }),
            (1u128..20).prop_map(|id| BudgetOp::Release { id }),
        ],
        1..64,
    )
}

proptest! {
    #[test]
    fn prop_budget_hierarchy_never_overshoots_and_failed_reserve_is_atomic(
        ops in arb_budget_ops()
    ) {
        let mut h = mk_hierarchy(1_000, 700, 500, BudgetThresholds::default());

        for op in ops {
            match op {
                BudgetOp::Reserve { id, est } => {
                    let snapshot = h.clone();
                    let res = h.reserve(res_id(id), usd_delta(est, 1));
                    if res.is_err() {
                        prop_assert_eq!(&h, &snapshot);
                    }
                }
                BudgetOp::Settle { id, actual } => {
                    let _ = h.settle(res_id(id), usd_delta(actual, 1));
                }
                BudgetOp::Release { id } => {
                    let _ = h.release(res_id(id));
                }
            }

            // Invariant: (spent - overage) + reserved <= limit on every tier
            for (tier, cap) in [
                (&h.fleet, 1_000u64),
                (&h.workflow, 700u64),
                (&h.task, 500u64),
            ] {
                let controlled_spent = tier.spent.cost_nano_usd.as_u64()
                    - tier.overage.cost_nano_usd.as_u64();
                let committed = controlled_spent + tier.reserved.cost_nano_usd.as_u64();
                prop_assert!(committed <= cap);
            }
        }
    }

    #[test]
    fn prop_delegate_rejects_unsubsumed_or_longer_expiry(
        child_offset in -100i64..200i64,
        suffix in "[a-z]{1,8}"
    ) {
        let now = ts(100);
        let parent_exp = ts(300);
        let mut parent = CapabilitySet::new();
        let parent_cap = Capability::fs_read("/invoices/*", WildcardPolicy::Deny).unwrap();
        parent.insert(CapabilityGrant {
            id: grant_id(1),
            capability: parent_cap.clone(),
            expires_at: parent_exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        }).unwrap();

        let child_exp = parent_exp + Duration::seconds(child_offset);
        let child_cap = Capability::fs_read(format!("/invoices_{suffix}/file"), WildcardPolicy::Deny).unwrap();
        // Sibling prefix must never be delegated
        prop_assert!(parent.delegate(&[(grant_id(2), child_cap)], child_exp, now).is_err());

        // Valid child path only succeeds if child_exp <= parent_exp
        let valid_child = Capability::fs_read(format!("/invoices/{suffix}"), WildcardPolicy::Deny).unwrap();
        let res = parent.delegate(&[(grant_id(3), valid_child)], child_exp, now);
        if child_exp <= parent_exp {
            prop_assert!(res.is_ok());
        } else {
            prop_assert!(res.is_err());
        }
    }

    #[test]
    fn prop_traversal_paths_always_rejected(
        prefix in "[a-z]{1,6}",
        hazard in prop_oneof![
            Just(".."),
            Just("%2e%2e"),
            Just("%2E%2E"),
            Just("%2f"),
            Just("\\"),
        ],
        tail in "[a-z]{1,6}",
    ) {
        let path = format!("/{prefix}/{hazard}/{tail}");
        prop_assert!(Capability::fs_read(&path, WildcardPolicy::AllowExplicit).is_err());
        prop_assert!(Capability::fs_write(&path, WildcardPolicy::AllowExplicit).is_err());
    }
}
