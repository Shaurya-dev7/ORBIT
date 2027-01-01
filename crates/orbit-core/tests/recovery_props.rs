//! Unit & property tests for `orbit-core::recovery` (F1.3).

use std::collections::BTreeMap;

use orbit_core::{
    classify_fork_effect_skip, plan_selective_workspace_revert, sha256_hex,
    validate_replay_workspace_base, AttemptEpoch, Capability, ContentDigest, EffectId,
    EffectRecord, EffectReversibilityClass, EffectStatus, FileRevertAction, IdempotencyKey,
    RecoveryPlanStatus, RecoveryScope, RegisteredCompensatorContract, SelectiveRevertPlanInput,
    TaskId, WildcardPolicy, WorkspaceCommitFileDelta, WorkspaceId,
};
use time::OffsetDateTime;
use uuid::Uuid;

fn d(s: &str) -> ContentDigest {
    ContentDigest::new(sha256_hex(s.as_bytes())).unwrap()
}

fn eff(tool: &str, status: EffectStatus, key: &str, task_id: TaskId) -> EffectRecord {
    EffectRecord {
        effect_id: EffectId::from_uuid(Uuid::new_v4()),
        task_id,
        attempt_epoch: AttemptEpoch::new(1),
        capability: Capability::mcp_tool("svc", tool, WildcardPolicy::Deny).unwrap(),
        idempotency_key: IdempotencyKey::new(key).unwrap(),
        request_digest: d(key),
        status,
        receipt_ref: None,
        resolution_source: None,
        updated_at: OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap(),
    }
}

#[test]
fn lancet_selective_revert_restores_deletes_and_detects_sibling_conflict() {
    let task_a = TaskId::from_uuid(Uuid::from_u128(1));
    let task_b = TaskId::from_uuid(Uuid::from_u128(2));
    let ws = WorkspaceId::from_uuid(Uuid::from_u128(9));

    let target_deltas = vec![
        // a.rs modified v1 -> v2 (current=2 => RestoreContent)
        WorkspaceCommitFileDelta {
            commit_id: "c1".into(),
            task_id: task_a,
            rel_path: "src/a.rs".into(),
            pre_version: 1,
            pre_sha256: Some(d("a-v1")),
            pre_artifact_ref: Some(d("a-v1").to_string()),
            post_version: 2,
            post_sha256: Some(d("a-v2")),
            op_kind: "upsert".into(),
        },
        // temp.rs created v0 -> v1 (current=1 => DeleteCreatedFile)
        WorkspaceCommitFileDelta {
            commit_id: "c1".into(),
            task_id: task_a,
            rel_path: "src/temp.rs".into(),
            pre_version: 0,
            pre_sha256: None,
            pre_artifact_ref: None,
            post_version: 1,
            post_sha256: Some(d("temp-v1")),
            op_kind: "upsert".into(),
        },
        // shared.rs modified v1 -> v2, then sibling B bumped v2 -> v3 => DependencyConflict
        WorkspaceCommitFileDelta {
            commit_id: "c1".into(),
            task_id: task_a,
            rel_path: "src/shared.rs".into(),
            pre_version: 1,
            pre_sha256: Some(d("s-v1")),
            pre_artifact_ref: Some(d("s-v1").to_string()),
            post_version: 2,
            post_sha256: Some(d("s-v2")),
            op_kind: "upsert".into(),
        },
    ];
    let sub_deltas = vec![WorkspaceCommitFileDelta {
        commit_id: "c2".into(),
        task_id: task_b,
        rel_path: "src/shared.rs".into(),
        pre_version: 2,
        pre_sha256: Some(d("s-v2")),
        pre_artifact_ref: Some(d("s-v2").to_string()),
        post_version: 3,
        post_sha256: Some(d("s-v3")),
        op_kind: "upsert".into(),
    }];
    let mut versions = BTreeMap::new();
    versions.insert("src/a.rs".into(), 2);
    versions.insert("src/temp.rs".into(), 1);
    versions.insert("src/shared.rs".into(), 3);

    let plan = plan_selective_workspace_revert(SelectiveRevertPlanInput {
        target_task_id: task_a,
        workspace_id: ws,
        scope: RecoveryScope::Full,
        acknowledge_irreversible_effects: false,
        target_file_deltas: &target_deltas,
        subsequent_file_deltas: &sub_deltas,
        current_file_versions: &versions,
        task_effects: &[],
        compensators: &BTreeMap::new(),
    });
    assert_eq!(plan.status, RecoveryPlanStatus::DependencyConflict);
    assert!(plan.has_dependency_conflicts);
    assert!(plan.file_actions.iter().any(
        |a| matches!(a, FileRevertAction::RestoreContent { rel_path, .. } if rel_path == "src/a.rs")
    ));
    assert!(plan
        .file_actions
        .iter()
        .any(|a| matches!(a, FileRevertAction::DeleteCreatedFile { rel_path, .. } if rel_path == "src/temp.rs")));
    assert!(plan.file_actions.iter().any(|a| matches!(
        a,
        FileRevertAction::DependencyConflict { rel_path, conflicting_task_ids, .. }
            if rel_path == "src/shared.rs" && conflicting_task_ids == &vec![task_b]
    )));
}

#[test]
fn irreversible_effects_block_full_scope_and_allow_partial_with_ack() {
    let task_a = TaskId::from_uuid(Uuid::from_u128(1));
    let ws = WorkspaceId::from_uuid(Uuid::from_u128(9));
    let effects = vec![
        eff("send_email", EffectStatus::Succeeded, "k1", task_a),
        eff("webhook_post", EffectStatus::OutcomeUnknown, "k2", task_a),
    ];

    let blocked = plan_selective_workspace_revert(SelectiveRevertPlanInput {
        target_task_id: task_a,
        workspace_id: ws,
        scope: RecoveryScope::Full,
        acknowledge_irreversible_effects: true,
        target_file_deltas: &[],
        subsequent_file_deltas: &[],
        current_file_versions: &BTreeMap::new(),
        task_effects: &effects,
        compensators: &BTreeMap::new(),
    });
    assert_eq!(blocked.status, RecoveryPlanStatus::BlockedIrreversible);
    assert!(!blocked.can_revert_local_files);
    assert_eq!(blocked.irreversible_effects.len(), 2);

    let partial = plan_selective_workspace_revert(SelectiveRevertPlanInput {
        target_task_id: task_a,
        workspace_id: ws,
        scope: RecoveryScope::LocalWorkspaceOnly,
        acknowledge_irreversible_effects: true,
        target_file_deltas: &[],
        subsequent_file_deltas: &[],
        current_file_versions: &BTreeMap::new(),
        task_effects: &effects,
        compensators: &BTreeMap::new(),
    });
    assert_eq!(partial.status, RecoveryPlanStatus::PartialLocalOnly);
    assert!(partial.can_revert_local_files);
    assert_eq!(partial.irreversible_effects.len(), 2);
}

#[test]
fn saga_compensators_order_strictly_lifo_and_fork_skips_committed() {
    let task_a = TaskId::from_uuid(Uuid::from_u128(1));
    let ws = WorkspaceId::from_uuid(Uuid::from_u128(9));
    let effects = vec![
        eff("create_branch", EffectStatus::Succeeded, "s1", task_a),
        eff("open_pr", EffectStatus::Succeeded, "s2", task_a),
    ];
    let mut comps = BTreeMap::new();
    comps.insert(
        "create_branch".to_string(),
        RegisteredCompensatorContract {
            tool_id: "create_branch".into(),
            compensator_tool_id: "delete_branch".into(),
            arg_mapping_json: serde_json::json!({"branch": "feat-x"}),
            reversibility_class: EffectReversibilityClass::CompensatableSaga,
        },
    );
    comps.insert(
        "open_pr".to_string(),
        RegisteredCompensatorContract {
            tool_id: "open_pr".into(),
            compensator_tool_id: "close_pr".into(),
            arg_mapping_json: serde_json::json!({"pr": 42}),
            reversibility_class: EffectReversibilityClass::CompensatableSaga,
        },
    );

    let plan = plan_selective_workspace_revert(SelectiveRevertPlanInput {
        target_task_id: task_a,
        workspace_id: ws,
        scope: RecoveryScope::Full,
        acknowledge_irreversible_effects: false,
        target_file_deltas: &[],
        subsequent_file_deltas: &[],
        current_file_versions: &BTreeMap::new(),
        task_effects: &effects,
        compensators: &comps,
    });
    assert_eq!(plan.status, RecoveryPlanStatus::Ready);
    assert_eq!(plan.saga_compensations.len(), 2);
    assert_eq!(plan.saga_compensations[0].compensator_tool_id, "close_pr");
    assert_eq!(
        plan.saga_compensations[1].compensator_tool_id,
        "delete_branch"
    );

    assert!(classify_fork_effect_skip(EffectStatus::Succeeded));
    assert!(classify_fork_effect_skip(EffectStatus::OutcomeUnknown));
    assert!(!classify_fork_effect_skip(EffectStatus::FailedSafe));

    assert!(validate_replay_workspace_base(&d("x"), &d("x")).is_ok());
    assert_eq!(
        validate_replay_workspace_base(&d("x"), &d("y"))
            .unwrap_err()
            .code(),
        "REPLAY_WORKSPACE_BASE_MISMATCH"
    );
}
