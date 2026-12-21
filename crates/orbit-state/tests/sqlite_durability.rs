//! Integration tests for `SqliteStore` WAL durability, fencing, idempotency,
//! `OUTCOME_UNKNOWN` blind-retry protection, and `LocalArtifactStore` integrity.

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, CheckpointKind, CheckpointRecord, ContentDigest, CoreError, EffectId,
    EffectRecord, EffectResolutionSource, EffectStatus, EffectTransition, GrantId, IdempotencyKey,
    NanoUsd, PayloadRef, StepKey, TaskId, TaskState, TaskTransitionTrigger, WildcardPolicy,
    WorkflowId,
};
use orbit_state::{LocalArtifactStore, SqliteStore, StateError, StateStore, SubmitTaskParams};
use tempfile::TempDir;
use time::OffsetDateTime;
use uuid::Uuid;

fn ts(secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000 + secs).expect("valid timestamp")
}

fn digest_a() -> ContentDigest {
    ContentDigest::new("a".repeat(64)).unwrap()
}

fn digest_b() -> ContentDigest {
    ContentDigest::new("b".repeat(64)).unwrap()
}

fn sample_agent() -> AgentSpec {
    let mut ceiling = CapabilitySet::new();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::from_u128(1)),
            capability: Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny).unwrap(),
            expires_at: ts(10_000),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();

    AgentSpec {
        agent_id: AgentId::from_uuid(Uuid::from_u128(10)),
        version: "1.0.0".to_string(),
        name: "billing-agent".to_string(),
        runtime: "python".to_string(),
        entrypoint: "billing:run".to_string(),
        capability_ceiling: ceiling,
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: ts(0),
    }
}

#[tokio::test]
async fn wal_mode_foreign_keys_and_close_reopen_durability() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("orbit.db");

    let agent = sample_agent();
    let wf_id = WorkflowId::from_uuid(Uuid::from_u128(20));
    let task_id = TaskId::from_uuid(Uuid::from_u128(30));
    let effect_id = EffectId::from_uuid(Uuid::from_u128(40));

    {
        let store = SqliteStore::connect(&db_path, false).await.unwrap();
        let ver = store.sqlite_version().await.unwrap();
        println!("Bundled SQLite version: {ver}");
        assert_eq!(store.journal_mode().await.unwrap().to_lowercase(), "wal");
        assert!(store.foreign_keys_enabled().await.unwrap());

        store.register_agent(&agent).await.unwrap();
        // Idempotent re-registration succeeds; differing spec fails with AgentVersionConflict
        store.register_agent(&agent).await.unwrap();
        let mut modified = agent.clone();
        modified.entrypoint = "evil:run".to_string();
        let err = store.register_agent(&modified).await.unwrap_err();
        assert!(matches!(
            err,
            StateError::Core(CoreError::AgentVersionConflict { .. })
        ));

        store
            .ensure_workflow(wf_id, &BudgetLimits::default(), ts(1))
            .await
            .unwrap();

        let stored = store
            .submit_task(SubmitTaskParams {
                task_id,
                workflow_id: wf_id,
                agent_id: agent.agent_id,
                agent_version: agent.version.clone(),
                priority: "high".to_string(),
                idempotency_key: IdempotencyKey::new("idem-task-1").unwrap(),
                request_digest: digest_a(),
                input_json: serde_json::json!({"amount": 42}),
                requested_caps: CapabilitySet::new(),
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: Vec::new(),
                now: ts(2),
            })
            .await
            .unwrap();
        assert_eq!(stored.record.state, TaskState::Created);

        // Created -> Queued -> Running (epoch = 1)
        store
            .transition_task(task_id, TaskTransitionTrigger::Admitted, None, ts(3))
            .await
            .unwrap();
        let running = store
            .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, ts(4))
            .await
            .unwrap();
        assert_eq!(running.state, TaskState::Running);
        assert_eq!(running.attempt_epoch, AttemptEpoch::new(1));

        // Commit checkpoint
        store
            .commit_checkpoint(
                &CheckpointRecord {
                    task_id,
                    step_key: StepKey::new("step-1").unwrap(),
                    attempt_epoch: AttemptEpoch::new(1),
                    schema_version: 1,
                    kind: CheckpointKind::Step,
                    payload_ref: PayloadRef::Inline {
                        media_type: "application/json".into(),
                        body: r#"{"ok":true}"#.into(),
                    },
                    payload_digest: digest_a(),
                    request_digest: None,
                    cost_nano_usd: NanoUsd::try_from_u64(500).unwrap(),
                    created_at: ts(5),
                },
                ts(5),
            )
            .await
            .unwrap();

        // Begin external effect (persisted as in_flight)
        let eff = store
            .begin_effect(
                &EffectRecord::new(
                    effect_id,
                    task_id,
                    AttemptEpoch::new(1),
                    Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny).unwrap(),
                    IdempotencyKey::new("charge-1").unwrap(),
                    digest_a(),
                    ts(6),
                ),
                ts(6),
            )
            .await
            .unwrap();
        assert_eq!(eff.status, EffectStatus::InFlight);

        store.close().await;
    }

    // Reopen the exact same .db file and verify 100% durable survival
    let reopened = SqliteStore::connect(&db_path, false).await.unwrap();
    let loaded_agent = reopened
        .get_agent(agent.agent_id, &agent.version)
        .await
        .unwrap()
        .expect("agent must survive reopen");
    assert_eq!(loaded_agent.name, "billing-agent");

    let loaded_task = reopened
        .get_task(task_id)
        .await
        .unwrap()
        .expect("task must survive reopen");
    assert_eq!(loaded_task.record.state, TaskState::Running);
    assert_eq!(loaded_task.record.attempt_epoch, AttemptEpoch::new(1));

    let cps = reopened.list_checkpoints(task_id).await.unwrap();
    assert_eq!(cps.len(), 1);
    assert_eq!(cps[0].step_key.as_str(), "step-1");

    let eff = reopened
        .get_effect(effect_id)
        .await
        .unwrap()
        .expect("effect must survive reopen");
    assert_eq!(eff.status, EffectStatus::InFlight);

    let events = reopened.list_events_for_task(task_id).await.unwrap();
    assert_eq!(events.len(), 5); // Created, Queued, Running, CheckpointCommitted, EffectStateChanged
    for w in events.windows(2) {
        assert!(
            w[0].seq_id < w[1].seq_id,
            "seq_id must be strictly monotonic"
        );
    }

    reopened.close().await;
}

#[tokio::test]
async fn fencing_idempotency_and_outcome_unknown_blind_retry_protection() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("orbit_fence.db");
    let store = SqliteStore::connect(&db_path, false).await.unwrap();

    let agent = sample_agent();
    let wf_id = WorkflowId::from_uuid(Uuid::from_u128(21));
    let task_id = TaskId::from_uuid(Uuid::from_u128(31));
    let effect_id = EffectId::from_uuid(Uuid::from_u128(41));

    store.register_agent(&agent).await.unwrap();
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), ts(1))
        .await
        .unwrap();

    let params = SubmitTaskParams {
        task_id,
        workflow_id: wf_id,
        agent_id: agent.agent_id,
        agent_version: agent.version.clone(),
        priority: "normal".to_string(),
        idempotency_key: IdempotencyKey::new("idem-dup").unwrap(),
        request_digest: digest_a(),
        input_json: serde_json::json!({}),
        requested_caps: CapabilitySet::new(),
        budget_limits: BudgetLimits::default(),
        deadline_at: None,
        required_tags: Vec::new(),
        now: ts(2),
    };
    let first = store.submit_task(params.clone()).await.unwrap();

    // Duplicate idempotency key with same digest returns existing task_id
    let mut dup_same = params.clone();
    dup_same.task_id = TaskId::from_uuid(Uuid::from_u128(999));
    let second = store.submit_task(dup_same).await.unwrap();
    assert_eq!(first.record.id, second.record.id);

    // Same idempotency key with differing digest returns IdempotencyConflict
    let mut dup_diff = params;
    dup_diff.request_digest = digest_b();
    let conflict = store.submit_task(dup_diff).await.unwrap_err();
    assert!(matches!(
        conflict,
        StateError::Core(CoreError::IdempotencyConflict { .. })
    ));

    // Drive to epoch=1 -> Recovering -> Queued -> Running (epoch=2)
    store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, ts(3))
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, ts(4))
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            TaskTransitionTrigger::RecoveryTriggered {
                reason: "crash".into(),
            },
            None,
            ts(5),
        )
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            TaskTransitionTrigger::RecoveryReadyToRequeue,
            None,
            ts(6),
        )
        .await
        .unwrap();
    let ep2 = store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, ts(7))
        .await
        .unwrap();
    assert_eq!(ep2.attempt_epoch, AttemptEpoch::new(2));

    // Stale zombie epoch=1 write must fail with StaleEpoch
    let stale_err = store
        .transition_task(
            task_id,
            TaskTransitionTrigger::Completed,
            Some(AttemptEpoch::new(1)),
            ts(8),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        stale_err,
        StateError::Core(CoreError::StaleEpoch { .. })
    ));

    // Effect OutcomeUnknown -> InFlight must fail with BlindRetryForbidden,
    // and accept ProviderReconciler / HumanApproval resolution.
    store
        .begin_effect(
            &EffectRecord::new(
                effect_id,
                task_id,
                AttemptEpoch::new(2),
                Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny).unwrap(),
                IdempotencyKey::new("eff-key-1").unwrap(),
                digest_a(),
                ts(9),
            ),
            ts(9),
        )
        .await
        .unwrap();

    let unknown = store
        .transition_effect(
            effect_id,
            Some(AttemptEpoch::new(2)),
            EffectTransition::MarkOutcomeUnknown,
            ts(10),
        )
        .await
        .unwrap();
    assert_eq!(unknown.status, EffectStatus::OutcomeUnknown);

    let blind_err = store
        .transition_effect(
            effect_id,
            Some(AttemptEpoch::new(2)),
            EffectTransition::RetryInFlight,
            ts(11),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        blind_err,
        StateError::Core(CoreError::BlindRetryForbidden { .. })
    ));

    let resolved = store
        .transition_effect(
            effect_id,
            None,
            EffectTransition::ResolveSucceeded {
                source: EffectResolutionSource::ProviderReconciler,
                receipt_ref: None,
            },
            ts(12),
        )
        .await
        .unwrap();
    assert_eq!(resolved.status, EffectStatus::Succeeded);

    store.close().await;
}

#[test]
fn local_artifact_store_atomic_write_and_corruption_detection() {
    let dir = TempDir::new().unwrap();
    let store = LocalArtifactStore::new(dir.path());
    let payload = b"orbit-research-artifact-payload";

    let (digest, len) = store.put_bytes(payload).unwrap();
    assert_eq!(len, payload.len() as u64);
    assert_eq!(store.get_bytes(&digest).unwrap(), payload);

    // Corrupt a byte on disk and verify read fails with CheckpointCorrupt
    let hex = digest.as_str();
    let blob_path = dir.path().join("artifacts").join(&hex[..2]).join(hex);
    let mut corrupted = std::fs::read(&blob_path).unwrap();
    corrupted[0] ^= 0xFF;
    std::fs::write(&blob_path, corrupted).unwrap();

    let err = store.get_bytes(&digest).unwrap_err();
    assert!(matches!(
        err,
        StateError::Core(CoreError::CheckpointCorrupt { .. })
    ));
}
