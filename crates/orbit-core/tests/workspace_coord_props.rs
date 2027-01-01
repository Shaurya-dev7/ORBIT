//! Unit and property-based tests for `orbit-core` workspace coordination (`STORM`).

use std::collections::BTreeMap;

use orbit_core::{
    check_enforcement_tier, normalize_workspace_rel_path, validate_storm_commit,
    workspace_lease_resource_key, AgentId, AttemptEpoch, ConflictKind, ContentDigest, CoreError,
    EventKind, SandboxEnforcementTier, TaskId, TaskRecord, TaskState, TaskTransitionTrigger,
    WorkflowId, WorkspaceEnforcementPolicy, WorkspaceFileVersion, WorkspaceId, WorkspacePatchOp,
    WorkspaceReadEntry, DEFAULT_WORKSPACE_RESERVATION_TTL_SECS,
};
use proptest::prelude::*;
use time::OffsetDateTime;
use uuid::Uuid;

fn digest(ch: char) -> ContentDigest {
    let s: String = std::iter::repeat_n(ch, 64).collect();
    ContentDigest::new(s).expect("valid hex digest")
}

fn task_id(n: u128) -> TaskId {
    TaskId::from_uuid(Uuid::from_u128(n))
}

fn fixed_time(secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000 + secs).expect("valid timestamp")
}

fn file_ver(path: &str, version: u64, ch: char) -> WorkspaceFileVersion {
    WorkspaceFileVersion {
        rel_path: path.to_string(),
        file_version: version,
        content_sha256: digest(ch),
        byte_len: 100,
        updated_by_task_id: Some(task_id(1)),
        updated_by_epoch: Some(AttemptEpoch::new(1)),
    }
}

fn upsert_op(path: &str, ch: char) -> WorkspacePatchOp {
    WorkspacePatchOp::Upsert {
        rel_path: path.to_string(),
        content_sha256: digest(ch),
        byte_len: 42,
        content_base64: None,
    }
}

#[test]
fn storm_detects_stale_read_only_dependency() {
    let mut versions = BTreeMap::new();
    versions.insert("src/types.rs".into(), file_ver("src/types.rs", 2, 'b'));
    versions.insert("src/impl.rs".into(), file_ver("src/impl.rs", 1, 'a'));

    let read_set = vec![
        WorkspaceReadEntry {
            rel_path: "src/types.rs".into(),
            observed_version: 1,
            observed_sha256: Some(digest('a')),
        },
        WorkspaceReadEntry {
            rel_path: "src/impl.rs".into(),
            observed_version: 1,
            observed_sha256: Some(digest('a')),
        },
    ];
    let target_ops = vec![upsert_op("src/impl.rs", 'c')];
    let leases = BTreeMap::new();

    let conflicts = validate_storm_commit(
        &read_set,
        &target_ops,
        &versions,
        &leases,
        &task_id(2),
        AttemptEpoch::new(1),
    )
    .expect_err("stale read-only dependency must fail commit");

    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].rel_path, "src/types.rs");
    assert_eq!(conflicts[0].expected_version, 1);
    assert_eq!(conflicts[0].current_version, 2);
    assert_eq!(conflicts[0].kind, ConflictKind::StaleReadDependency);
    assert_eq!(conflicts[0].holder_task_id, None);
}

#[test]
fn storm_detects_target_modified_and_rejects_blind_overwrite() {
    let mut versions = BTreeMap::new();
    versions.insert("src/a.rs".into(), file_ver("src/a.rs", 3, 'c'));
    versions.insert("src/b.rs".into(), file_ver("src/b.rs", 1, 'a'));

    // Read a.rs at v2 (stale target) + blind write to existing b.rs + create brand-new c.rs
    let read_set = vec![WorkspaceReadEntry {
        rel_path: "src/a.rs".into(),
        observed_version: 2,
        observed_sha256: Some(digest('b')),
    }];
    let target_ops = vec![
        upsert_op("src/a.rs", 'd'),
        WorkspacePatchOp::Delete {
            rel_path: "src/b.rs".into(),
        },
        upsert_op("src/new.rs", 'e'),
    ];
    let leases = BTreeMap::new();

    let conflicts = validate_storm_commit(
        &read_set,
        &target_ops,
        &versions,
        &leases,
        &task_id(10),
        AttemptEpoch::new(1),
    )
    .expect_err("stale target and blind delete must be rejected");

    assert_eq!(conflicts.len(), 2);
    assert_eq!(conflicts[0].rel_path, "src/a.rs");
    assert_eq!(conflicts[0].kind, ConflictKind::TargetModified);
    assert_eq!(conflicts[0].expected_version, 2);
    assert_eq!(conflicts[0].current_version, 3);
    assert_eq!(conflicts[1].rel_path, "src/b.rs");
    assert_eq!(conflicts[1].kind, ConflictKind::TargetModified);
    assert_eq!(conflicts[1].expected_version, 0);
    assert_eq!(conflicts[1].current_version, 1);

    // Brand-new file creation without prior read succeeds when not conflicting.
    let new_only = vec![upsert_op("src/new.rs", 'e')];
    assert!(validate_storm_commit(
        &[],
        &new_only,
        &versions,
        &leases,
        &task_id(10),
        AttemptEpoch::new(1),
    )
    .is_ok());
}

#[test]
fn storm_enforces_reservation_lease_ownership_by_task_and_epoch() {
    let mut versions = BTreeMap::new();
    versions.insert("src/lib.rs".into(), file_ver("src/lib.rs", 1, 'a'));

    let read_set = vec![WorkspaceReadEntry {
        rel_path: "src/lib.rs".into(),
        observed_version: 1,
        observed_sha256: Some(digest('a')),
    }];
    let target_ops = vec![upsert_op("src/lib.rs", 'b')];

    let owner = task_id(42);
    let other = task_id(99);
    let mut leases = BTreeMap::new();
    leases.insert("src/lib.rs".into(), (owner, AttemptEpoch::new(2)));

    // Same (task_id, epoch) succeeds.
    assert!(validate_storm_commit(
        &read_set,
        &target_ops,
        &versions,
        &leases,
        &owner,
        AttemptEpoch::new(2),
    )
    .is_ok());

    // Different task rejected with LeaseHeldByOther.
    let other_conflicts = validate_storm_commit(
        &read_set,
        &target_ops,
        &versions,
        &leases,
        &other,
        AttemptEpoch::new(2),
    )
    .expect_err("other task must not bypass lease");
    assert_eq!(other_conflicts.len(), 1);
    assert_eq!(other_conflicts[0].kind, ConflictKind::LeaseHeldByOther);
    assert_eq!(other_conflicts[0].holder_task_id, Some(owner));
    assert_eq!(other_conflicts[0].expected_version, 1);
    assert_eq!(other_conflicts[0].current_version, 1);

    // Same task with stale epoch also rejected.
    let stale_epoch_conflicts = validate_storm_commit(
        &read_set,
        &target_ops,
        &versions,
        &leases,
        &owner,
        AttemptEpoch::new(1),
    )
    .expect_err("stale epoch must not bypass lease");
    assert_eq!(stale_epoch_conflicts.len(), 1);
    assert_eq!(
        stale_epoch_conflicts[0].kind,
        ConflictKind::LeaseHeldByOther
    );
    assert_eq!(stale_epoch_conflicts[0].holder_task_id, Some(owner));
}

#[test]
fn normalize_workspace_rel_path_rejects_traversal_and_invalid_inputs() {
    let invalid = [
        "",
        "/etc/passwd",
        "C:\\Windows\\System32",
        "C:/Windows/System32",
        "C:",
        "../secret",
        "a/../b",
        "./a",
        "a/./b",
        "a\\b",
        "a\0b",
        "a\nb",
        "a//b",
        "a/b/",
        ".git",
        ".git/config",
        ".git/HEAD",
        "sub/.git/config",
    ];
    for p in invalid {
        let err = normalize_workspace_rel_path(p).expect_err(&format!("must reject {p:?}"));
        assert_eq!(err.code(), "WORKSPACE_PATH_INVALID");
        assert!(!err.is_retryable());
    }

    assert_eq!(
        normalize_workspace_rel_path("crates/orbit-core/src/lib.rs").unwrap(),
        "crates/orbit-core/src/lib.rs"
    );
    assert_eq!(
        normalize_workspace_rel_path("README.md").unwrap(),
        "README.md"
    );
}

#[test]
fn check_enforcement_tier_fails_closed_for_strict_policy() {
    assert_eq!(
        WorkspaceEnforcementPolicy::default(),
        WorkspaceEnforcementPolicy::StrictOsEnforced
    );
    assert_eq!(DEFAULT_WORKSPACE_RESERVATION_TTL_SECS, 15);

    let err = check_enforcement_tier(
        WorkspaceEnforcementPolicy::StrictOsEnforced,
        SandboxEnforcementTier::UnenforcedDev,
    )
    .expect_err("strict policy must reject unenforced dev tier");
    assert_eq!(err.code(), "WORKSPACE_ENFORCEMENT_REQUIRED");
    assert!(!err.is_retryable());

    for tier in [
        SandboxEnforcementTier::OsEnforcedOci,
        SandboxEnforcementTier::OsEnforcedLandlock,
        SandboxEnforcementTier::OsEnforcedSeatbelt,
    ] {
        assert!(tier.is_os_enforced());
        assert!(check_enforcement_tier(WorkspaceEnforcementPolicy::StrictOsEnforced, tier).is_ok());
        assert_eq!(SandboxEnforcementTier::parse(tier.as_str()).unwrap(), tier);
    }

    assert!(check_enforcement_tier(
        WorkspaceEnforcementPolicy::AllowDevFallback,
        SandboxEnforcementTier::UnenforcedDev,
    )
    .is_ok());
}

#[test]
fn workspace_errors_events_keys_and_fsm_transitions_work() {
    let ws = WorkspaceId::from_uuid(Uuid::from_u128(7));
    assert_eq!(
        workspace_lease_resource_key(&ws, "src/lib.rs"),
        format!("workspace:{ws}:src/lib.rs")
    );

    let err_cases = [
        (
            CoreError::WorkspaceNotFound {
                workspace_id: ws.to_string(),
            },
            "WORKSPACE_NOT_FOUND",
            false,
        ),
        (
            CoreError::WorkspaceConflicted {
                workspace_id: ws.to_string(),
                reason: "stale".into(),
            },
            "WORKSPACE_CONFLICTED",
            true,
        ),
        (
            CoreError::WorkspacePathInvalid {
                path: "../x".into(),
                reason: "traversal".into(),
            },
            "WORKSPACE_PATH_INVALID",
            false,
        ),
        (
            CoreError::WorkspaceEnforcementRequired {
                reason: "missing oci".into(),
            },
            "WORKSPACE_ENFORCEMENT_REQUIRED",
            false,
        ),
        (
            CoreError::WorkspaceBypassDetected {
                workspace_id: ws.to_string(),
                reason: "dirty file".into(),
            },
            "WORKSPACE_BYPASS_DETECTED",
            false,
        ),
        (
            CoreError::TaskQuarantined {
                task_id: task_id(1),
                reason: "bypass".into(),
            },
            "TASK_QUARANTINED",
            false,
        ),
    ];
    for (err, code, retryable) in err_cases {
        assert_eq!(err.code(), code);
        assert_eq!(err.is_retryable(), retryable);
    }

    // Serde round-trip for new event kinds and patch ops.
    for kind in [
        EventKind::WorkspaceRegistered,
        EventKind::WorkspaceReadRecorded,
        EventKind::WorkspaceCommitApplied,
        EventKind::WorkspaceCommitConflicted,
        EventKind::WorkspaceReservationGranted,
        EventKind::TaskQuarantined,
        EventKind::TaskQuarantineCleared,
    ] {
        let json = serde_json::to_string(&kind).unwrap();
        let parsed: EventKind = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, kind);
    }

    // FSM: Running -> Conflicted -> Queued and Running/Conflicted/Paused/WaitingSync -> Quarantined -> Queued
    let mut task = TaskRecord::new(
        task_id(1),
        WorkflowId::from_uuid(Uuid::nil()),
        AgentId::from_uuid(Uuid::nil()),
        fixed_time(0),
    );
    task.transition(TaskTransitionTrigger::Admitted, fixed_time(1))
        .unwrap();
    task.transition(TaskTransitionTrigger::Dispatched, fixed_time(2))
        .unwrap();
    assert_eq!(task.attempt_epoch, AttemptEpoch::new(1));

    task.transition(
        TaskTransitionTrigger::WorkspaceConflicted {
            reason: "conflict".into(),
        },
        fixed_time(3),
    )
    .unwrap();
    assert_eq!(task.state, TaskState::Conflicted);
    assert_eq!(task.attempt_epoch, AttemptEpoch::new(1));

    task.transition(
        TaskTransitionTrigger::WorkspaceConflictResolved,
        fixed_time(4),
    )
    .unwrap();
    assert_eq!(task.state, TaskState::Queued);
    assert_eq!(task.attempt_epoch, AttemptEpoch::new(1));

    task.transition(TaskTransitionTrigger::Dispatched, fixed_time(5))
        .unwrap();
    assert_eq!(task.attempt_epoch, AttemptEpoch::new(2));

    task.transition(
        TaskTransitionTrigger::Quarantined {
            reason: "bypass".into(),
        },
        fixed_time(6),
    )
    .unwrap();
    assert_eq!(task.state, TaskState::Quarantined);
    assert_eq!(task.attempt_epoch, AttemptEpoch::new(2));

    task.transition(TaskTransitionTrigger::QuarantineCleared, fixed_time(7))
        .unwrap();
    assert_eq!(task.state, TaskState::Queued);
    assert_eq!(task.attempt_epoch, AttemptEpoch::new(2));
}

proptest! {
    #[test]
    fn prop_storm_never_accepts_stale_read_dependency(
        entries in prop::collection::vec((0usize..8, 0u64..10, 0u64..10), 1..12),
        target_indices in prop::collection::vec(0usize..8, 0..4),
    ) {
        let mut versions = BTreeMap::new();
        let mut read_set = Vec::new();
        let mut any_mismatch = false;

        for (idx, observed, actual) in entries {
            let path = format!("src/f{idx}.rs");
            if actual > 0 {
                versions.insert(path.clone(), file_ver(&path, actual, 'a'));
            }
            read_set.push(WorkspaceReadEntry {
                rel_path: path,
                observed_version: observed,
                observed_sha256: None,
            });
        }

        // Compute mismatch against the final materialized `versions` map.
        for entry in &read_set {
            let current = versions.get(&entry.rel_path).map(|f| f.file_version).unwrap_or(0);
            if current != entry.observed_version {
                any_mismatch = true;
            }
        }

        let target_ops: Vec<WorkspacePatchOp> = target_indices
            .into_iter()
            .map(|idx| upsert_op(&format!("src/f{idx}.rs"), 'b'))
            .collect();

        let res = validate_storm_commit(
            &read_set,
            &target_ops,
            &versions,
            &BTreeMap::new(),
            &task_id(1),
            AttemptEpoch::new(1),
        );

        if any_mismatch {
            prop_assert!(res.is_err());
        }
    }
}
