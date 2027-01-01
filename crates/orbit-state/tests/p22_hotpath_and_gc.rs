use std::time::Instant;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, CheckpointKind, CheckpointRecord, ContentDigest, GrantId, IdempotencyKey,
    NanoUsd, PayloadRef, StateAcl, StateScope, StepKey, TaskId, TaskState, TaskTransitionTrigger,
    UsageSource, WildcardPolicy, WorkflowId,
};
use orbit_state::{
    LocalArtifactStore, SqliteConfig, SqliteStore, StateCallerContext, StateStore,
    SubmitTaskParams, UsageRecordParams, WriteStateParams,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

fn digest(label: &str) -> ContentDigest {
    ContentDigest::new(hex::encode(Sha256::digest(label.as_bytes()))).unwrap()
}

fn test_agent(now: OffsetDateTime) -> AgentSpec {
    let mut ceiling = CapabilitySet::new();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
            expires_at: now + Duration::days(365),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_write("workflow.*", WildcardPolicy::AllowExplicit)
                .unwrap(),
            expires_at: now + Duration::days(365),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    AgentSpec {
        agent_id: AgentId::from_uuid(Uuid::new_v4()),
        version: "1.0.0".to_string(),
        name: "p22-bench-agent".to_string(),
        runtime: "python".to_string(),
        entrypoint: "main.py".to_string(),
        capability_ceiling: ceiling,
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: now,
    }
}

#[tokio::test]
async fn p22_single_tx_atomicity_and_stale_epoch_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("atomicity.db");
    let store = SqliteStore::connect_with_config(&db, SqliteConfig::default())
        .await
        .unwrap();
    let now = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();
    let agent = test_agent(now);
    store.register_agent(&agent).await.unwrap();

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let tid = TaskId::from_uuid(Uuid::new_v4());
    let task = store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf,
            agent_id: agent.agent_id,
            agent_version: agent.version.clone(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new("p22-atom-1").unwrap(),
            request_digest: digest("atom-1"),
            input_json: json!({ "ok": true }),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    assert_eq!(task.record.state, TaskState::Created);

    // Created -> Queued -> Running (epoch increments to 1).
    let queued = store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    assert_eq!(queued.state, TaskState::Queued);
    let running = store
        .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    assert_eq!(running.attempt_epoch, AttemptEpoch::new(1));

    // Valid checkpoint commits atomically with event.
    let cp = CheckpointRecord {
        task_id: tid,
        step_key: StepKey::new("step_1").unwrap(),
        attempt_epoch: running.attempt_epoch,
        schema_version: 1,
        kind: CheckpointKind::Step,
        payload_ref: PayloadRef::Inline {
            media_type: "application/json".to_string(),
            body: r#"{"v":1}"#.to_string(),
        },
        payload_digest: digest("step-1"),
        request_digest: Some(digest("req-1")),
        cost_nano_usd: NanoUsd::ZERO,
        created_at: now,
    };
    store.commit_checkpoint(&cp, now).await.unwrap();

    // Stale epoch checkpoint MUST fail and leave zero extra checkpoint rows.
    let stale_cp = CheckpointRecord {
        task_id: tid,
        step_key: StepKey::new("step_stale").unwrap(),
        attempt_epoch: AttemptEpoch::new(0),
        schema_version: 1,
        kind: CheckpointKind::Step,
        payload_ref: PayloadRef::Inline {
            media_type: "application/json".to_string(),
            body: r#"{"v":0}"#.to_string(),
        },
        payload_digest: digest("stale"),
        request_digest: Some(digest("req-stale")),
        cost_nano_usd: NanoUsd::ZERO,
        created_at: now,
    };
    assert!(store.commit_checkpoint(&stale_cp, now).await.is_err());
    let cps = store.list_checkpoints(tid).await.unwrap();
    assert_eq!(cps.len(), 1);
}

#[tokio::test]
async fn p22_sql_group_by_metrics_exact_parity() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("metrics.db");
    let store = SqliteStore::connect_with_config(&db, SqliteConfig::default())
        .await
        .unwrap();
    let now = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();
    let agent = test_agent(now);
    store.register_agent(&agent).await.unwrap();

    let wf1 = WorkflowId::from_uuid(Uuid::new_v4());
    let wf2 = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf1, &BudgetLimits::default(), now)
        .await
        .unwrap();
    store
        .ensure_workflow(wf2, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let mut ids = Vec::new();
    for (i, (wf, prio)) in [
        (wf1, "high"),
        (wf1, "normal"),
        (wf2, "critical"),
        (wf2, "low"),
        (wf2, "normal"),
    ]
    .into_iter()
    .enumerate()
    {
        let tid = TaskId::from_uuid(Uuid::new_v4());
        store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf,
                agent_id: agent.agent_id,
                agent_version: agent.version.clone(),
                priority: prio.to_string(),
                idempotency_key: IdempotencyKey::new(format!("m-{i}")).unwrap(),
                request_digest: digest(&format!("m-{i}")),
                input_json: json!({}),
                requested_caps: CapabilitySet::new(),
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: vec![],
                now,
            })
            .await
            .unwrap();
        ids.push((tid, wf));
    }

    // Move task 0 -> Completed, task 1 -> Running, task 2 -> Failed, task 3 -> Paused, task 4 -> Queued.
    store
        .transition_task(ids[0].0, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    let r0 = store
        .transition_task(ids[0].0, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    store
        .complete_task_fenced(ids[0].0, r0.attempt_epoch, json!({"ok":true}), now)
        .await
        .unwrap();

    store
        .transition_task(ids[1].0, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(ids[1].0, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    store
        .transition_task(ids[2].0, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    let r2 = store
        .transition_task(ids[2].0, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    store
        .transition_task(
            ids[2].0,
            TaskTransitionTrigger::Failed {
                reason: "exhausted".to_string(),
            },
            Some(r2.attempt_epoch),
            now,
        )
        .await
        .unwrap();

    store
        .transition_task(ids[3].0, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    let r3 = store
        .transition_task(ids[3].0, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    store
        .transition_task(
            ids[3].0,
            TaskTransitionTrigger::Paused {
                reason: "manual".to_string(),
            },
            Some(r3.attempt_epoch),
            now,
        )
        .await
        .unwrap();

    store
        .transition_task(ids[4].0, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();

    // Seed mixed usage rows (measured, estimated, replayed, tool).
    store
        .record_usage(UsageRecordParams {
            record_id: Uuid::new_v4(),
            workflow_id: wf1,
            task_id: ids[0].0,
            attempt_epoch: r0.attempt_epoch,
            operation_kind: "llm".to_string(),
            provider: "mock".to_string(),
            target_name: "gpt-mock".to_string(),
            usage_source: UsageSource::Measured,
            input_tokens: 100,
            output_tokens: 50,
            cost_nano_usd: NanoUsd::try_from_u64(1500).unwrap(),
            replayed: false,
            kernel_overhead_us: 200,
            upstream_latency_ms: 40,
            cache_hit: false,
            fallback_used: false,
            created_at: now,
        })
        .await
        .unwrap();
    store
        .record_usage(UsageRecordParams {
            record_id: Uuid::new_v4(),
            workflow_id: wf1,
            task_id: ids[0].0,
            attempt_epoch: r0.attempt_epoch,
            operation_kind: "llm".to_string(),
            provider: "mock".to_string(),
            target_name: "gpt-mock".to_string(),
            usage_source: UsageSource::Estimated,
            input_tokens: 20,
            output_tokens: 10,
            cost_nano_usd: NanoUsd::try_from_u64(300).unwrap(),
            replayed: false,
            kernel_overhead_us: 100,
            upstream_latency_ms: 15,
            cache_hit: false,
            fallback_used: true,
            created_at: now,
        })
        .await
        .unwrap();
    store
        .record_usage(UsageRecordParams {
            record_id: Uuid::new_v4(),
            workflow_id: wf1,
            task_id: ids[0].0,
            attempt_epoch: r0.attempt_epoch,
            operation_kind: "llm".to_string(),
            provider: "mock".to_string(),
            target_name: "gpt-mock".to_string(),
            usage_source: UsageSource::Measured,
            input_tokens: 100,
            output_tokens: 50,
            cost_nano_usd: NanoUsd::try_from_u64(1500).unwrap(),
            replayed: true,
            kernel_overhead_us: 50,
            upstream_latency_ms: 1,
            cache_hit: false,
            fallback_used: false,
            created_at: now,
        })
        .await
        .unwrap();
    store
        .record_usage(UsageRecordParams {
            record_id: Uuid::new_v4(),
            workflow_id: wf1,
            task_id: ids[0].0,
            attempt_epoch: r0.attempt_epoch,
            operation_kind: "tool".to_string(),
            provider: "internal".to_string(),
            target_name: "search".to_string(),
            usage_source: UsageSource::Measured,
            input_tokens: 0,
            output_tokens: 0,
            cost_nano_usd: NanoUsd::ZERO,
            replayed: false,
            kernel_overhead_us: 80,
            upstream_latency_ms: 25,
            cache_hit: false,
            fallback_used: false,
            created_at: now,
        })
        .await
        .unwrap();

    let snap = store.compute_metrics_snapshot().await.unwrap();
    assert_eq!(snap.tasks_total, 5);
    assert_eq!(snap.tasks_completed, 1);
    assert_eq!(snap.tasks_failed, 1);
    assert_eq!(snap.tasks_paused, 1);
    assert_eq!(snap.queue_depth, 1);
    assert_eq!(snap.active_workflows_running, 1);
    assert_eq!(snap.per_priority_queued.normal, 1);
    assert_eq!(snap.measured_input_tokens, 100);
    assert_eq!(snap.measured_output_tokens, 50);
    assert_eq!(snap.measured_cost_nano_usd, 1500);
    assert_eq!(snap.estimated_input_tokens, 20);
    assert_eq!(snap.estimated_output_tokens, 10);
    assert_eq!(snap.estimated_cost_nano_usd, 300);
    assert_eq!(snap.llm_calls_total, 3);
    assert_eq!(snap.llm_calls_replayed, 1);
    assert_eq!(snap.replay_avoided_cost_nano_usd, 1500);
    assert_eq!(snap.model_fallbacks_total, 1);
    assert_eq!(snap.tool_calls_total, 1);
    assert_eq!(snap.by_model.len(), 1);
    assert_eq!(snap.by_tool.len(), 1);
}

#[tokio::test]
async fn p22_ten_cycle_wal_gc_soak_and_hotpath_latency() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("soak.db");
    let art_dir = dir.path().join("artifacts");
    let artifacts = LocalArtifactStore::new(&art_dir);
    let store = SqliteStore::connect_with_config(&db, SqliteConfig::default())
        .await
        .unwrap();
    let now = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();
    let agent = test_agent(now);
    store.register_agent(&agent).await.unwrap();

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();

    // Put one live referenced artifact and one unreferenced artifact.
    let (live_digest, live_len) = artifacts.put_bytes(b"live-payload-survives-gc").unwrap();
    let live_blob = PayloadRef::Blob {
        digest: live_digest.clone(),
        media_type: "application/octet-stream".to_string(),
        byte_len: live_len,
    };
    let _orphan = artifacts.put_bytes(b"orphan-garbage-reclaimed").unwrap();

    let mut cycle_latencies_ms = Vec::with_capacity(200);
    let mut first_task_id = None;

    for cycle in 0..10u32 {
        for j in 0..20u32 {
            let t0 = Instant::now();
            let tid = TaskId::from_uuid(Uuid::new_v4());
            if first_task_id.is_none() {
                first_task_id = Some(tid);
            }
            store
                .submit_task(SubmitTaskParams {
                    task_id: tid,
                    workflow_id: wf,
                    agent_id: agent.agent_id,
                    agent_version: agent.version.clone(),
                    priority: "normal".to_string(),
                    idempotency_key: IdempotencyKey::new(format!("soak-{cycle}-{j}")).unwrap(),
                    request_digest: digest(&format!("soak-{cycle}-{j}")),
                    input_json: json!({ "cycle": cycle, "j": j }),
                    requested_caps: CapabilitySet::new(),
                    budget_limits: BudgetLimits::default(),
                    deadline_at: None,
                    required_tags: vec![],
                    now,
                })
                .await
                .unwrap();

            store
                .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
                .await
                .unwrap();
            let running = store
                .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
                .await
                .unwrap();

            let pref = if cycle == 0 && j == 0 {
                live_blob.clone()
            } else {
                PayloadRef::Inline {
                    media_type: "application/json".to_string(),
                    body: format!(r#"{{"c":{cycle},"j":{j}}}"#),
                }
            };
            let cp = CheckpointRecord {
                task_id: tid,
                step_key: StepKey::new("done").unwrap(),
                attempt_epoch: running.attempt_epoch,
                schema_version: 1,
                kind: CheckpointKind::Step,
                payload_ref: pref,
                payload_digest: live_digest.clone(),
                request_digest: Some(digest(&format!("cp-req-{cycle}-{j}"))),
                cost_nano_usd: NanoUsd::ZERO,
                created_at: now,
            };
            store.commit_checkpoint(&cp, now).await.unwrap();

            store
                .complete_task_fenced(tid, running.attempt_epoch, json!({"ok":true}), now)
                .await
                .unwrap();
            cycle_latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        // Write an expired shared_state row and sweep + passive WAL checkpoint.
        let caller = StateCallerContext {
            principals: vec![agent.agent_id.as_uuid().to_string()],
            task_id: first_task_id,
            attempt_epoch: Some(AttemptEpoch::new(1)),
        };
        let _ = store
            .write_shared_state(WriteStateParams {
                scope: StateScope::Workflow,
                scope_id: wf.as_uuid().to_string(),
                key: format!("exp-{cycle}"),
                value: json!({ "c": cycle }),
                expected_version: 0,
                conflict_policy: None,
                acl: Some(StateAcl::default_for_scope(
                    StateScope::Workflow,
                    agent.agent_id.as_uuid().to_string(),
                )),
                base_value: None,
                ttl_seconds: Some(1),
                summary: None,
                tags: vec![],
                embedding: None,
                embedding_model: None,
                tenant_id: None,
                caller,
                now,
            })
            .await;

        let _ = store
            .purge_expired_shared_state(now + Duration::seconds(60))
            .await
            .unwrap();
        assert!(store.wal_checkpoint_passive_if_sqlite().await.unwrap());
    }

    cycle_latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let p50_ms = cycle_latencies_ms[cycle_latencies_ms.len() / 2];
    println!("p22_hotpath_submit_checkpoint_complete_p50_ms={p50_ms:.2}");

    // Verify referenced artifact survived all 10 cycles.
    let referenced = store.list_referenced_artifact_digests().await.unwrap();
    assert!(referenced.contains(live_digest.as_str()));
    assert!(artifacts.get_bytes(&live_digest).is_ok());

    let snap = store.compute_metrics_snapshot().await.unwrap();
    assert_eq!(snap.tasks_total, 200);
    assert_eq!(snap.tasks_completed, 200);
}
