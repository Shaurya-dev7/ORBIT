//! Property & unit tests for `orbit-core::state_coord`:
//! ACLs across 4 scopes, monotonic CAS versioning, all 5 conflict policies,
//! 3-way structured merge, namespace validation, and TTL resource leases.

use proptest::prelude::*;
use serde_json::json;
use time::{Duration as TimeDuration, OffsetDateTime};
use uuid::Uuid;

use orbit_core::{
    authorize_state_read, authorize_state_write, can_acquire_lease, evaluate_state_write,
    exclusive_state_lease_key, validate_lease_owner, validate_state_key_and_namespace,
    AttemptEpoch, Capability, ConflictPolicy, CoreError, LeaseRecord, StateAcl,
    StateConflictDecision, StateScope, StateWriteEvaluationInput, TaskId, WorkflowId,
};

#[test]
fn acl_and_scope_namespace_validation_enforced() {
    for scope in [
        StateScope::PrivateAgent,
        StateScope::Task,
        StateScope::Workflow,
        StateScope::SharedProject,
    ] {
        let priv_acl = StateAcl {
            owner: "agent-a".into(),
            readers: vec!["agent-b".into()],
            writers: vec![],
        };
        assert!(authorize_state_read(&priv_acl, "agent-a").is_ok());
        assert!(authorize_state_write(&priv_acl, "agent-a").is_ok());
        assert!(authorize_state_read(&priv_acl, "agent-b").is_ok());
        assert!(matches!(
            authorize_state_write(&priv_acl, "agent-b"),
            Err(CoreError::StateAccessDenied { .. })
        ));
        assert!(matches!(
            authorize_state_read(&priv_acl, "agent-c"),
            Err(CoreError::StateAccessDenied { .. })
        ));

        let scope_default = StateAcl::default_for_scope(scope, "owner-1");
        match scope {
            StateScope::PrivateAgent | StateScope::Task => {
                assert!(authorize_state_read(&scope_default, "other").is_err());
                assert!(authorize_state_write(&scope_default, "other").is_err());
            }
            StateScope::Workflow | StateScope::SharedProject => {
                assert!(authorize_state_read(&scope_default, "other").is_ok());
                assert!(authorize_state_write(&scope_default, "other").is_ok());
            }
        }
    }

    let (ns, read_cap, write_cap) =
        validate_state_key_and_namespace(StateScope::Workflow, "wf-123", "notes.summary").unwrap();
    assert_eq!(ns, "workflow.wf-123.notes.summary");
    assert_eq!(
        read_cap,
        Capability::state_read(
            "workflow.wf-123.notes.summary",
            orbit_core::WildcardPolicy::Deny
        )
        .unwrap()
    );
    assert_eq!(
        write_cap,
        Capability::state_write(
            "workflow.wf-123.notes.summary",
            orbit_core::WildcardPolicy::Deny
        )
        .unwrap()
    );

    // Wildcards and path hazards rejected on concrete keys / scope IDs
    assert!(validate_state_key_and_namespace(StateScope::Workflow, "wf-123", "notes.*").is_err());
    assert!(validate_state_key_and_namespace(StateScope::Workflow, "wf.123", "notes").is_err());
    assert!(validate_state_key_and_namespace(StateScope::Workflow, "wf-123", "../etc").is_err());
}

#[test]
fn all_five_conflict_policies_behave_deterministically() {
    let curr = json!({"a": 1, "b": 2});
    let base = json!({"a": 1, "b": 2});

    // 1. RejectStale: exact version matches, stale fails with retryable StateConflict
    let ok = evaluate_state_write(StateWriteEvaluationInput {
        scope: StateScope::Workflow,
        scope_id: "wf1",
        key: "doc",
        policy: ConflictPolicy::RejectStale,
        expected_version: 2,
        current_version: 2,
        current_value: Some(&curr),
        incoming_value: &json!({"a": 9}),
        base_value: None,
        caller_has_active_lease: false,
    });
    assert_eq!(
        ok,
        StateConflictDecision::Apply {
            new_version: 3,
            merged_value: json!({"a": 9}),
        }
    );

    let stale = evaluate_state_write(StateWriteEvaluationInput {
        scope: StateScope::Workflow,
        scope_id: "wf1",
        key: "doc",
        policy: ConflictPolicy::RejectStale,
        expected_version: 1,
        current_version: 2,
        current_value: Some(&curr),
        incoming_value: &json!({"a": 9}),
        base_value: None,
        caller_has_active_lease: false,
    });
    let stale_err = stale.into_apply_or_escalate().unwrap_err();
    assert_eq!(stale_err.code(), "CONFLICT_STALE_VERSION");
    assert!(stale_err.is_retryable());

    // 2. ExclusiveLock: requires lease even on version match
    let req_lease = evaluate_state_write(StateWriteEvaluationInput {
        scope: StateScope::Workflow,
        scope_id: "wf1",
        key: "doc",
        policy: ConflictPolicy::ExclusiveLock,
        expected_version: 2,
        current_version: 2,
        current_value: Some(&curr),
        incoming_value: &json!({"a": 9}),
        base_value: None,
        caller_has_active_lease: false,
    });
    let lease_err = req_lease.into_apply_or_escalate().unwrap_err();
    assert_eq!(lease_err.code(), "LEASE_REQUIRED");
    assert!(lease_err.is_retryable());

    let locked_ok = evaluate_state_write(StateWriteEvaluationInput {
        scope: StateScope::Workflow,
        scope_id: "wf1",
        key: "doc",
        policy: ConflictPolicy::ExclusiveLock,
        expected_version: 2,
        current_version: 2,
        current_value: Some(&curr),
        incoming_value: &json!({"a": 9}),
        base_value: None,
        caller_has_active_lease: true,
    });
    assert!(matches!(
        locked_ok,
        StateConflictDecision::Apply { new_version: 3, .. }
    ));

    // 3. StructuredMerge: 3-way disjoint succeeds, colliding fails
    let merged = evaluate_state_write(StateWriteEvaluationInput {
        scope: StateScope::Workflow,
        scope_id: "wf1",
        key: "doc",
        policy: ConflictPolicy::StructuredMerge,
        expected_version: 1,
        current_version: 2,
        // Current changed "a": 1 -> 10
        current_value: Some(&json!({"a": 10, "b": 2})),
        // Incoming changed "b": 2 -> 20 and added "c": 30 relative to base
        incoming_value: &json!({"a": 1, "b": 20, "c": 30}),
        base_value: Some(&base),
        caller_has_active_lease: false,
    });
    assert_eq!(
        merged,
        StateConflictDecision::Apply {
            new_version: 3,
            merged_value: json!({"a": 10, "b": 20, "c": 30}),
        }
    );

    let collision = evaluate_state_write(StateWriteEvaluationInput {
        scope: StateScope::Workflow,
        scope_id: "wf1",
        key: "doc",
        policy: ConflictPolicy::StructuredMerge,
        expected_version: 1,
        current_version: 2,
        current_value: Some(&json!({"a": 10, "b": 2})),
        incoming_value: &json!({"a": 99, "b": 2}),
        base_value: Some(&base),
        caller_has_active_lease: false,
    });
    assert!(matches!(
        collision.into_apply_or_escalate(),
        Err(CoreError::StateConflict { .. })
    ));

    // 4. Escalate: returns Escalate instead of silently overwriting
    let esc = evaluate_state_write(StateWriteEvaluationInput {
        scope: StateScope::Workflow,
        scope_id: "wf1",
        key: "doc",
        policy: ConflictPolicy::Escalate,
        expected_version: 1,
        current_version: 2,
        current_value: Some(&curr),
        incoming_value: &json!({"a": 9}),
        base_value: None,
        caller_has_active_lease: false,
    });
    assert!(matches!(
        esc,
        StateConflictDecision::Escalate {
            expected_version: 1,
            current_version: 2,
            ..
        }
    ));

    // 5. SerializeQueue: serialized stale writers advance monotonically
    let ser = evaluate_state_write(StateWriteEvaluationInput {
        scope: StateScope::Workflow,
        scope_id: "wf1",
        key: "doc",
        policy: ConflictPolicy::SerializeQueue,
        expected_version: 1,
        current_version: 2,
        current_value: Some(&curr),
        incoming_value: &json!({"a": 9}),
        base_value: None,
        caller_has_active_lease: false,
    });
    assert_eq!(
        ser,
        StateConflictDecision::Apply {
            new_version: 3,
            merged_value: json!({"a": 9}),
        }
    );
}

#[test]
fn lease_acquisition_expiry_and_monotonic_fencing_token() {
    let now = OffsetDateTime::UNIX_EPOCH + TimeDuration::seconds(1_000);
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let t1 = TaskId::from_uuid(Uuid::new_v4());
    let t2 = TaskId::from_uuid(Uuid::new_v4());
    let rk = exclusive_state_lease_key(StateScope::Workflow, "wf1", "counter");

    let tok1 = can_acquire_lease(None, &rk, t1, AttemptEpoch::new(1), now).unwrap();
    assert_eq!(tok1, 1);

    let lease1 = LeaseRecord {
        resource_key: rk.clone(),
        workflow_id: wf,
        holder_task_id: t1,
        attempt_epoch: AttemptEpoch::new(1),
        fencing_token: tok1,
        acquired_at: now,
        expires_at: now + TimeDuration::seconds(10),
    };

    // Contending task gets LeaseHeld (retryable)
    let held_err =
        can_acquire_lease(Some(&lease1), &rk, t2, AttemptEpoch::new(1), now).unwrap_err();
    assert_eq!(held_err.code(), "LEASE_HELD");
    assert!(held_err.is_retryable());

    // Wrong epoch or wrong task fails owner validation
    assert!(matches!(
        validate_lease_owner(Some(&lease1), &rk, t1, AttemptEpoch::new(2), now),
        Err(CoreError::LeaseNotHeld { .. })
    ));
    assert!(matches!(
        validate_lease_owner(Some(&lease1), &rk, t2, AttemptEpoch::new(1), now),
        Err(CoreError::LeaseNotHeld { .. })
    ));

    // After expiry, t2 acquires and fencing_token increments monotonically
    let after = now + TimeDuration::seconds(15);
    assert!(matches!(
        validate_lease_owner(Some(&lease1), &rk, t1, AttemptEpoch::new(1), after),
        Err(CoreError::LeaseNotHeld { .. })
    ));
    let tok2 = can_acquire_lease(Some(&lease1), &rk, t2, AttemptEpoch::new(1), after).unwrap();
    assert_eq!(tok2, 2);
}

proptest! {
    #[test]
    fn prop_disjoint_structured_merge_preserves_both_updates(
        a in 0i64..1000,
        b in 0i64..1000,
        c in 1001i64..2000,
        d in 1001i64..2000,
        curr_ver in 1u64..100,
    ) {
        let base = json!({"left": a, "right": b});
        let current = json!({"left": c, "right": b});
        let incoming = json!({"left": a, "right": d});
        let dec = evaluate_state_write(StateWriteEvaluationInput {
            scope: StateScope::Workflow,
            scope_id: "wf-prop",
            key: "obj",
            policy: ConflictPolicy::StructuredMerge,
            expected_version: curr_ver.saturating_sub(1),
            current_version: curr_ver,
            current_value: Some(&current),
            incoming_value: &incoming,
            base_value: Some(&base),
            caller_has_active_lease: false,
        });
        prop_assert_eq!(
            dec,
            StateConflictDecision::Apply {
                new_version: curr_ver + 1,
                merged_value: json!({"left": c, "right": d}),
            }
        );
    }
}
