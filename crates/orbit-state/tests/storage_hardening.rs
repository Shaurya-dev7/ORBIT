//! Phase 2.1 Storage Hardening Tests (`orbit-state`):
//! 1. SQLite >= 3.54.0 version pin & enforcement failure path
//! 2. Concurrent WAL readers (16 tasks) + single writer stress test
//! 3. Read-only pool guard (`query_only` / `read_only`)
//! 4. Transaction rollback atomicity
//! 5. Startup reconciliation completeness
//! 6. WAL checkpoint (Truncate) & `VACUUM INTO` backup recovery
//! 7. Artifact interrupted-write cleanup & corruption hardening
//! 8. StorageHealth diagnostics

use std::sync::Arc;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilitySet,
    ContentDigest, CoreError, EffectId, EffectRecord, EffectStatus, EventKind, IdempotencyKey,
    TaskId, TaskState, TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_state::{
    LocalArtifactStore, SqliteConfig, SqliteStore, StateError, StateStore, SubmitTaskParams,
    WalCheckpointMode,
};
use tempfile::TempDir;
use time::OffsetDateTime;
use uuid::Uuid;

fn ts(secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000 + secs).expect("valid timestamp")
}

fn digest_a() -> ContentDigest {
    ContentDigest::new("a".repeat(64)).unwrap()
}

fn sample_agent(agent_id: AgentId) -> AgentSpec {
    AgentSpec {
        agent_id,
        version: "1.0.0".to_string(),
        name: "hardening-agent".to_string(),
        runtime: "python".to_string(),
        entrypoint: "agent:run".to_string(),
        capability_ceiling: CapabilitySet::new(),
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: ts(0),
    }
}

fn parse_ver(v: &str) -> (u32, u32, u32) {
    let mut parts = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

#[tokio::test]
async fn sqlite_version_pin_and_enforcement() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("ver.db");

    // Default enforce_min_sqlite_version = true against (3, 54, 0) must succeed
    let store = SqliteStore::connect(&db_path, true).await.unwrap();
    let ver = store.sqlite_version().await.unwrap();
    println!("Phase 2.1 Bundled SQLite version: {ver}");
    assert!(
        parse_ver(&ver) >= (3, 54, 0),
        "expected sqlite >= 3.54.0, got {ver}"
    );
    store.close().await;

    // Higher mock minimum must fail cleanly with UnsupportedSqliteVersion
    let cfg = SqliteConfig {
        enforce_min_sqlite_version: true,
        min_sqlite_version: (99, 0, 0),
        ..Default::default()
    };
    let err = SqliteStore::connect_with_config(&db_path, cfg)
        .await
        .unwrap_err();
    assert!(matches!(err, StateError::UnsupportedSqliteVersion { .. }));
}

#[tokio::test]
async fn concurrent_wal_readers_and_single_writer_stress() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("stress.db"), true)
            .await
            .unwrap(),
    );

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), ts(1))
        .await
        .unwrap();

    // Seed initial task so readers always have rows to fetch
    let seed_tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: seed_tid,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new("seed").unwrap(),
            request_digest: digest_a(),
            input_json: serde_json::json!({}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now: ts(2),
        })
        .await
        .unwrap();

    // Spawn 16 concurrent reader tasks while writer performs a burst of writes
    let mut reader_handles = Vec::new();
    for _ in 0..16 {
        let s = Arc::clone(&store);
        reader_handles.push(tokio::spawn(async move {
            for _ in 0..20 {
                let _ = s.list_agents().await.unwrap();
                let _ = s.list_tasks(None).await.unwrap();
                let _ = s.list_events_for_task(seed_tid).await.unwrap();
            }
        }));
    }

    for i in 0..25 {
        let tid = TaskId::from_uuid(Uuid::new_v4());
        store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf_id,
                agent_id,
                agent_version: "1.0.0".to_string(),
                priority: "normal".to_string(),
                idempotency_key: IdempotencyKey::new(format!("w-{i}")).unwrap(),
                request_digest: digest_a(),
                input_json: serde_json::json!({"i": i}),
                requested_caps: CapabilitySet::new(),
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: Vec::new(),
                now: ts(10 + i),
            })
            .await
            .unwrap();
    }

    for h in reader_handles {
        h.await.unwrap();
    }
}

#[tokio::test]
async fn reader_pool_rejects_write_statements() {
    let dir = TempDir::new().unwrap();
    let store = SqliteStore::connect(&dir.path().join("ro.db"), true)
        .await
        .unwrap();

    let err = sqlx::query(
        "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at)
         VALUES ('00000000-0000-0000-0000-000000000001', '{}', '{}', 'active', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .execute(store.reader_pool())
    .await
    .unwrap_err();

    let msg = err.to_string().to_lowercase();
    assert!(
        msg.contains("readonly") || msg.contains("read-only") || msg.contains("attempt to write"),
        "expected read-only rejection, got: {msg}"
    );
    store.close().await;
}

#[tokio::test]
async fn transaction_rollback_atomicity_leaves_zero_partial_state() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("rollback.db");
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());

    {
        let store = SqliteStore::connect(&db_path, true).await.unwrap();
        let mut tx = store.begin_immediate().await.unwrap();
        sqlx::query(
            "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at)
             VALUES (?1, '{}', '{}', 'active', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(wf_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
        // Drop / rollback without commit
        tx.rollback().await.unwrap();

        assert!(store.get_workflow_limits(wf_id).await.unwrap().is_none());
        store.close().await;
    }

    let reopened = SqliteStore::connect(&db_path, true).await.unwrap();
    assert!(reopened.get_workflow_limits(wf_id).await.unwrap().is_none());
    reopened.close().await;
}

#[tokio::test]
async fn startup_reconciliation_completeness() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("reconcile.db");

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let t_plain_running = TaskId::from_uuid(Uuid::new_v4());
    let t_in_flight_effect = TaskId::from_uuid(Uuid::new_v4());
    let t_failed_orphan = TaskId::from_uuid(Uuid::new_v4());
    let eff_id = EffectId::from_uuid(Uuid::new_v4());
    let worker_id = Uuid::new_v4();

    {
        let store = SqliteStore::connect(&db_path, true).await.unwrap();
        store.register_agent(&sample_agent(agent_id)).await.unwrap();
        store
            .ensure_workflow(wf_id, &BudgetLimits::default(), ts(1))
            .await
            .unwrap();

        // (a) Running task with no in-flight effects
        for (tid, key) in [
            (t_plain_running, "k-plain"),
            (t_in_flight_effect, "k-eff"),
            (t_failed_orphan, "k-orphan"),
        ] {
            store
                .submit_task(SubmitTaskParams {
                    task_id: tid,
                    workflow_id: wf_id,
                    agent_id,
                    agent_version: "1.0.0".to_string(),
                    priority: "normal".to_string(),
                    idempotency_key: IdempotencyKey::new(key).unwrap(),
                    request_digest: digest_a(),
                    input_json: serde_json::json!({}),
                    requested_caps: CapabilitySet::new(),
                    budget_limits: BudgetLimits::default(),
                    deadline_at: None,
                    required_tags: Vec::new(),
                    now: ts(2),
                })
                .await
                .unwrap();
            store
                .transition_task(tid, TaskTransitionTrigger::Admitted, None, ts(3))
                .await
                .unwrap();
            store
                .transition_task(tid, TaskTransitionTrigger::Dispatched, None, ts(4))
                .await
                .unwrap();
        }

        // (b) In-flight effect on t_in_flight_effect
        store
            .begin_effect(
                &EffectRecord::new(
                    eff_id,
                    t_in_flight_effect,
                    AttemptEpoch::new(1),
                    Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny).unwrap(),
                    IdempotencyKey::new("eff-orphan-1").unwrap(),
                    digest_a(),
                    ts(5),
                ),
                ts(5),
            )
            .await
            .unwrap();

        // (c) Failed task with an orphaned budget_reservation
        store
            .transition_task(
                t_failed_orphan,
                TaskTransitionTrigger::Failed {
                    reason: "failed".into(),
                },
                None,
                ts(6),
            )
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO budget_reservations (reservation_id, workflow_id, task_id, estimated_json, created_at)
             VALUES (?1, ?2, ?3, '{}', '2026-01-01T00:00:00Z')",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(wf_id.as_uuid().to_string())
        .bind(t_failed_orphan.as_uuid().to_string())
        .execute(store.writer_pool())
        .await
        .unwrap();

        // (d) Online worker
        store
            .upsert_worker(worker_id, "python", 12345, "healthy", &[], ts(7))
            .await
            .unwrap();

        store.close().await;
    }

    let reopened = SqliteStore::connect(&db_path, true).await.unwrap();
    let report = reopened.reconcile_on_startup(ts(100)).await.unwrap();

    assert_eq!(report.effects_marked_unknown, 1);
    assert_eq!(report.tasks_paused_for_unknown_effect, 1);
    assert_eq!(report.tasks_marked_recovering, 1);
    assert_eq!(report.orphaned_reservations_released, 1);
    assert_eq!(report.workers_marked_offline, 1);

    assert_eq!(
        reopened
            .get_task(t_plain_running)
            .await
            .unwrap()
            .unwrap()
            .record
            .state,
        TaskState::Recovering
    );
    assert_eq!(
        reopened
            .get_task(t_in_flight_effect)
            .await
            .unwrap()
            .unwrap()
            .record
            .state,
        TaskState::Paused
    );
    assert_eq!(
        reopened.get_effect(eff_id).await.unwrap().unwrap().status,
        EffectStatus::OutcomeUnknown
    );
    let workers = reopened.list_workers().await.unwrap();
    assert_eq!(workers[0].status, "offline");

    let ev_plain = reopened
        .list_events_for_task(t_plain_running)
        .await
        .unwrap();
    assert!(ev_plain
        .iter()
        .any(|e| e.kind == EventKind::RecoveryInitiated));
    let ev_orphan = reopened
        .list_events_for_task(t_failed_orphan)
        .await
        .unwrap();
    assert!(ev_orphan
        .iter()
        .any(|e| e.kind == EventKind::BudgetReleased));

    reopened.close().await;
}

#[tokio::test]
async fn wal_checkpoint_truncate_and_vacuum_into_backup_recovery() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("primary.db");
    let backup_path = dir.path().join("backup.db");

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let store = SqliteStore::connect(&db_path, true).await.unwrap();
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    let stats = store
        .wal_checkpoint(WalCheckpointMode::Truncate)
        .await
        .unwrap();
    assert_eq!(stats.busy, 0);

    store.backup_to(&backup_path).await.unwrap();
    // Refuses overwrite
    assert!(store.backup_to(&backup_path).await.is_err());
    store.close().await;

    let restored = SqliteStore::connect(&backup_path, true).await.unwrap();
    let agents = restored.list_agents().await.unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].agent_id, agent_id);
    restored.close().await;
}

#[test]
fn artifact_interrupted_write_and_corruption_hardening() {
    let dir = TempDir::new().unwrap();
    let artifacts = LocalArtifactStore::new(dir.path());
    let payload = b"important-research-output";
    let (digest, _) = artifacts.put_bytes(payload).unwrap();

    // Drop stray .tmp files in shard dir and root dir
    let hex = digest.as_str();
    let shard = dir.path().join("artifacts").join(&hex[..2]);
    std::fs::write(shard.join(".tmp-stray-1.tmp"), b"half").unwrap();
    std::fs::write(dir.path().join("artifacts").join("orphan.tmp"), b"x").unwrap();

    let removed = artifacts.cleanup_orphaned_temps().unwrap();
    assert_eq!(removed, 2);
    // Valid blob untouched
    assert_eq!(artifacts.get_bytes(&digest).unwrap(), payload);

    // Truncated zero-byte blob
    let blob_path = shard.join(hex);
    std::fs::write(&blob_path, b"").unwrap();
    let trunc_err = artifacts.get_bytes(&digest).unwrap_err();
    assert!(matches!(
        trunc_err,
        StateError::Core(CoreError::CheckpointCorrupt { .. })
    ));

    // Bit-flipped blob + idempotent re-put refuses to trust corrupt file on disk
    let mut bad = payload.to_vec();
    bad[0] ^= 0xFF;
    std::fs::write(&blob_path, &bad).unwrap();
    assert!(matches!(
        artifacts.get_bytes(&digest).unwrap_err(),
        StateError::Core(CoreError::CheckpointCorrupt { .. })
    ));
    assert!(matches!(
        artifacts.put_bytes(payload).unwrap_err(),
        StateError::Core(CoreError::CheckpointCorrupt { .. })
    ));
}

#[tokio::test]
async fn storage_health_diagnostics_reports_healthy_and_version() {
    let dir = TempDir::new().unwrap();
    let store = SqliteStore::connect(&dir.path().join("health.db"), true)
        .await
        .unwrap();
    let artifacts = LocalArtifactStore::new(dir.path());

    let health = store.check_health(&artifacts).await;
    assert_eq!(health.status, "healthy");
    assert_eq!(health.journal_mode.to_lowercase(), "wal");
    assert!(health.reader_pool_ok);
    assert!(health.writer_pool_ok);
    assert!(health.integrity_ok);
    assert!(health.artifact_store_ok);
    assert!(parse_ver(&health.sqlite_version) >= (3, 54, 0));

    store.close().await;
}
