//! Step 2.2 — Repeatable Automated Chaos & Recovery Harness (120 Seeded Scenarios).
//!
//! Covers 6 failure categories (20 deterministic scenarios each = 120 total):
//! 1. Worker process crashes (single & multi-epoch `epoch=1 -> 2 -> 3`)
//! 2. Stale / zombie worker fencing (`STALE_EPOCH` + `ZombieEpochRejected`)
//! 3. Mid-effect crashes (`OUTCOME_UNKNOWN` + reconciler / human approval)
//! 4. IPC disconnects & heartbeat lease timeouts
//! 5. Daemon restart mid-flight (`reconcile_on_startup`)
//! 6. Corrupt or incompatible checkpoints (`CHECKPOINT_CORRUPT` / `CHECKPOINT_INCOMPATIBLE`)

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilitySet,
    CheckpointKind, CheckpointRecord, ContentDigest, CoreError, EffectId, EffectRecord,
    EffectResolutionSource, EffectStatus, EffectTransition, EventKind, IdempotencyKey, NanoUsd,
    PayloadRef, StepKey, TaskId, TaskState, TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_state::{SqliteStore, StateError, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, SchedulerConfig, Supervisor, SupervisorConfig};
use serde::Serialize;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Deterministic SplitMix64 PRNG so every chaos run is 100% reproducible from `seed: u64`.
struct SeededRng {
    state: u64,
}

impl SeededRng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }
}

#[derive(Debug, Clone, Serialize)]
struct CategoryStats {
    category: &'static str,
    total: usize,
    passed: usize,
    failed: usize,
}

#[derive(Debug, Clone, Serialize)]
struct ChaosReport {
    seed: u64,
    total_scenarios: usize,
    total_passed: usize,
    total_failed: usize,
    categories: Vec<CategoryStats>,
}

fn mock_worker_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_orbit_mock_worker"))
}

fn digest_a() -> ContentDigest {
    ContentDigest::new("a".repeat(64)).unwrap()
}

fn digest_b() -> ContentDigest {
    ContentDigest::new("b".repeat(64)).unwrap()
}

fn sample_agent(agent_id: AgentId, schema_version: u32) -> AgentSpec {
    AgentSpec {
        agent_id,
        version: "1.0.0".to_string(),
        name: "chaos-agent".to_string(),
        runtime: "rust-mock".to_string(),
        entrypoint: "chaos:run".to_string(),
        capability_ceiling: CapabilitySet::new(),
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: schema_version,
        status: AgentStatus::Active,
        created_at: OffsetDateTime::now_utc(),
    }
}

async fn start_supervisor(
    dir: &TempDir,
    db_name: &str,
    heartbeat_timeout: Duration,
) -> (
    Arc<SqliteStore>,
    Arc<Supervisor<SqliteStore>>,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let db_path = dir.path().join(db_name);
    let store = Arc::new(SqliteStore::connect(&db_path, true).await.unwrap());
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 4,
        max_per_agent_concurrency: 4,
    };
    cfg.heartbeat_timeout = heartbeat_timeout;
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let shutdown = CancellationToken::new();
    let sup_clone = Arc::clone(&supervisor);
    let shut_clone = shutdown.clone();
    let handle = tokio::spawn(async move {
        sup_clone.run(shut_clone).await.unwrap();
    });
    (store, supervisor, shutdown, handle)
}

async fn submit_and_admit(
    store: &SqliteStore,
    wf_id: WorkflowId,
    agent_id: AgentId,
    key: &str,
    input: serde_json::Value,
) -> TaskId {
    let now = OffsetDateTime::now_utc();
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(key).unwrap(),
            request_digest: digest_a(),
            input_json: input,
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    tid
}

async fn wait_for_state(store: &SqliteStore, task_id: TaskId, target: TaskState) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(t) = store.get_task(task_id).await.unwrap() {
            if t.record.state == target {
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {task_id} -> {target:?}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chaos_120_seeded_scenarios_across_six_failure_categories() {
    let seed: u64 = std::env::var("ORBIT_CHAOS_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x02B1_7C4A_0522_0001);
    let mut rng = SeededRng::new(seed);
    let mut categories = Vec::new();

    // -----------------------------------------------------------------------
    // Category 1: Worker process crashes (single & multi-epoch 1 -> 2 -> 3)
    // -----------------------------------------------------------------------
    {
        let dir = TempDir::new().unwrap();
        let (store, _sup, shutdown, handle) =
            start_supervisor(&dir, "cat1.db", Duration::from_secs(5)).await;
        let agent_id = AgentId::from_uuid(Uuid::new_v4());
        let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
        store
            .register_agent(&sample_agent(agent_id, 1))
            .await
            .unwrap();

        let mut passed = 0usize;
        for i in 0..20 {
            let crash_until: u64 = if rng.next_bool() { 2 } else { 1 };
            let tid = submit_and_admit(
                &store,
                wf_id,
                agent_id,
                &format!("cat1-{i}"),
                serde_json::json!({
                    "behavior": "multi_crash",
                    "crash_until_epoch": crash_until,
                }),
            )
            .await;

            wait_for_state(&store, tid, TaskState::Completed).await;
            let t = store.get_task(tid).await.unwrap().unwrap();
            assert_eq!(t.record.attempt_epoch.as_u64(), crash_until + 1);
            let cps = store.list_checkpoints(tid).await.unwrap();
            assert_eq!(cps.len(), (crash_until + 1) as usize);
            passed += 1;
        }
        shutdown.cancel();
        let _ = handle.await;
        categories.push(CategoryStats {
            category: "worker_process_crashes",
            total: 20,
            passed,
            failed: 20 - passed,
        });
    }

    // -----------------------------------------------------------------------
    // Category 2: Stale / zombie worker fencing
    // -----------------------------------------------------------------------
    {
        let dir = TempDir::new().unwrap();
        let store = SqliteStore::connect(&dir.path().join("cat2.db"), true)
            .await
            .unwrap();
        let agent_id = AgentId::from_uuid(Uuid::new_v4());
        let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
        store
            .register_agent(&sample_agent(agent_id, 1))
            .await
            .unwrap();

        let mut passed = 0usize;
        for i in 0..20 {
            let now = OffsetDateTime::now_utc();
            let tid = submit_and_admit(
                &store,
                wf_id,
                agent_id,
                &format!("cat2-{i}"),
                serde_json::json!({}),
            )
            .await;
            // Epoch 1 -> Recovering -> Queued -> Epoch 2 (or 3)
            let target_epoch = if rng.next_bool() { 3 } else { 2 };
            for _ in 0..target_epoch {
                let cur = store.get_task(tid).await.unwrap().unwrap();
                if cur.record.state == TaskState::Running {
                    store
                        .transition_task(
                            tid,
                            TaskTransitionTrigger::RecoveryTriggered {
                                reason: "freeze".into(),
                            },
                            None,
                            now,
                        )
                        .await
                        .unwrap();
                    store
                        .transition_task(
                            tid,
                            TaskTransitionTrigger::RecoveryReadyToRequeue,
                            None,
                            now,
                        )
                        .await
                        .unwrap();
                }
                store
                    .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
                    .await
                    .unwrap();
            }

            let stale_epoch = AttemptEpoch::new(1 + (rng.next_u64() % (target_epoch - 1)));
            let err = store
                .complete_task_fenced(tid, stale_epoch, serde_json::json!({"zombie": true}), now)
                .await
                .unwrap_err();
            assert!(matches!(
                err,
                StateError::Core(CoreError::StaleEpoch { .. })
            ));

            let cp_err = store
                .commit_checkpoint(
                    &CheckpointRecord {
                        task_id: tid,
                        step_key: StepKey::new("zombie_step").unwrap(),
                        attempt_epoch: stale_epoch,
                        schema_version: 1,
                        kind: CheckpointKind::Step,
                        payload_ref: PayloadRef::Inline {
                            media_type: "text/plain".into(),
                            body: "bad".into(),
                        },
                        payload_digest: digest_a(),
                        request_digest: None,
                        cost_nano_usd: NanoUsd::ZERO,
                        created_at: now,
                    },
                    now,
                )
                .await
                .unwrap_err();
            assert!(matches!(
                cp_err,
                StateError::Core(CoreError::StaleEpoch { .. })
            ));

            let evs = store.list_events_for_task(tid).await.unwrap();
            assert!(evs.iter().any(|e| e.kind == EventKind::ZombieEpochRejected));
            passed += 1;
        }
        store.close().await;
        categories.push(CategoryStats {
            category: "zombie_epoch_fencing",
            total: 20,
            passed,
            failed: 20 - passed,
        });
    }

    // -----------------------------------------------------------------------
    // Category 3: Mid-effect crashes (OUTCOME_UNKNOWN + reconciler/approval)
    // -----------------------------------------------------------------------
    {
        let dir = TempDir::new().unwrap();
        let (store, _sup, shutdown, handle) =
            start_supervisor(&dir, "cat3.db", Duration::from_secs(5)).await;
        let agent_id = AgentId::from_uuid(Uuid::new_v4());
        let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
        store
            .register_agent(&sample_agent(agent_id, 1))
            .await
            .unwrap();

        let mut passed = 0usize;
        for i in 0..20 {
            let tid = submit_and_admit(
                &store,
                wf_id,
                agent_id,
                &format!("cat3-{i}"),
                serde_json::json!({"behavior": "effect_in_flight_then_crash"}),
            )
            .await;

            wait_for_state(&store, tid, TaskState::Paused).await;
            let effs = store.list_effects_for_task(tid).await.unwrap();
            assert_eq!(effs.len(), 1);
            assert_eq!(effs[0].status, EffectStatus::OutcomeUnknown);

            // Blind retry must be forbidden
            let blind = store
                .transition_effect(
                    effs[0].effect_id,
                    None,
                    EffectTransition::RetryInFlight,
                    OffsetDateTime::now_utc(),
                )
                .await
                .unwrap_err();
            assert!(matches!(
                blind,
                StateError::Core(CoreError::BlindRetryForbidden { .. })
            ));

            let now = OffsetDateTime::now_utc();
            let trigger = if rng.next_bool() {
                EffectTransition::ResolveSucceeded {
                    source: EffectResolutionSource::ProviderReconciler,
                    receipt_ref: None,
                }
            } else {
                EffectTransition::ResolveFailedSafe {
                    source: EffectResolutionSource::HumanApproval {
                        actor: "chaos-op".into(),
                        note: "verified".into(),
                    },
                }
            };
            store
                .transition_effect(effs[0].effect_id, None, trigger, now)
                .await
                .unwrap();
            store
                .transition_task(tid, TaskTransitionTrigger::ResumedFromPause, None, now)
                .await
                .unwrap();

            wait_for_state(&store, tid, TaskState::Completed).await;
            passed += 1;
        }
        shutdown.cancel();
        let _ = handle.await;
        categories.push(CategoryStats {
            category: "mid_effect_outcome_unknown",
            total: 20,
            passed,
            failed: 20 - passed,
        });
    }

    // -----------------------------------------------------------------------
    // Category 4: IPC disconnects & heartbeat lease timeouts
    // -----------------------------------------------------------------------
    {
        let dir = TempDir::new().unwrap();
        let (store, _sup, shutdown, handle) =
            start_supervisor(&dir, "cat4.db", Duration::from_millis(120)).await;
        let agent_id = AgentId::from_uuid(Uuid::new_v4());
        let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
        store
            .register_agent(&sample_agent(agent_id, 1))
            .await
            .unwrap();

        let mut passed = 0usize;
        for i in 0..20 {
            let behavior = if i % 2 == 0 {
                "ipc_disconnect_mid_run"
            } else {
                "heartbeat_stall"
            };
            let tid = submit_and_admit(
                &store,
                wf_id,
                agent_id,
                &format!("cat4-{i}"),
                serde_json::json!({"behavior": behavior}),
            )
            .await;

            wait_for_state(&store, tid, TaskState::Completed).await;
            let t = store.get_task(tid).await.unwrap().unwrap();
            assert_eq!(t.record.attempt_epoch, AttemptEpoch::new(2));
            passed += 1;
        }
        shutdown.cancel();
        let _ = handle.await;
        categories.push(CategoryStats {
            category: "ipc_disconnect_and_heartbeat_timeout",
            total: 20,
            passed,
            failed: 20 - passed,
        });
    }

    // -----------------------------------------------------------------------
    // Category 5: Daemon restart mid-flight (reconcile_on_startup)
    // -----------------------------------------------------------------------
    {
        let mut passed = 0usize;
        for i in 0..20 {
            let dir = TempDir::new().unwrap();
            let db_path = dir.path().join("cat5.db");
            let agent_id = AgentId::from_uuid(Uuid::new_v4());
            let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
            let tid = TaskId::from_uuid(Uuid::new_v4());
            let with_effect = rng.next_bool();

            {
                let store = SqliteStore::connect(&db_path, true).await.unwrap();
                let now = OffsetDateTime::now_utc();
                store
                    .register_agent(&sample_agent(agent_id, 1))
                    .await
                    .unwrap();
                store
                    .ensure_workflow(wf_id, &BudgetLimits::default(), now)
                    .await
                    .unwrap();
                store
                    .submit_task(SubmitTaskParams {
                        task_id: tid,
                        workflow_id: wf_id,
                        agent_id,
                        agent_version: "1.0.0".to_string(),
                        priority: "normal".to_string(),
                        idempotency_key: IdempotencyKey::new(format!("cat5-{i}")).unwrap(),
                        request_digest: digest_a(),
                        input_json: serde_json::json!({"behavior": "succeed"}),
                        requested_caps: CapabilitySet::new(),
                        budget_limits: BudgetLimits::default(),
                        deadline_at: None,
                        required_tags: Vec::new(),
                        now,
                    })
                    .await
                    .unwrap();
                store
                    .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
                    .await
                    .unwrap();
                store
                    .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
                    .await
                    .unwrap();

                if with_effect {
                    let eff_id = EffectId::from_uuid(Uuid::new_v4());
                    store
                        .begin_effect(
                            &EffectRecord::new(
                                eff_id,
                                tid,
                                AttemptEpoch::new(1),
                                Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny)
                                    .unwrap(),
                                IdempotencyKey::new(format!("cat5-eff-{i}")).unwrap(),
                                digest_a(),
                                now,
                            ),
                            now,
                        )
                        .await
                        .unwrap();
                }
                store.close().await;
            }

            let reopened = SqliteStore::connect(&db_path, true).await.unwrap();
            let report = reopened
                .reconcile_on_startup(OffsetDateTime::now_utc())
                .await
                .unwrap();

            if with_effect {
                assert_eq!(report.effects_marked_unknown, 1);
                assert_eq!(report.tasks_paused_for_unknown_effect, 1);
                assert_eq!(
                    reopened.get_task(tid).await.unwrap().unwrap().record.state,
                    TaskState::Paused
                );
            } else {
                assert_eq!(report.tasks_marked_recovering, 1);
                assert_eq!(
                    reopened.get_task(tid).await.unwrap().unwrap().record.state,
                    TaskState::Recovering
                );
            }
            reopened.close().await;
            passed += 1;
        }
        categories.push(CategoryStats {
            category: "daemon_restart_mid_flight",
            total: 20,
            passed,
            failed: 20 - passed,
        });
    }

    // -----------------------------------------------------------------------
    // Category 6: Corrupt or incompatible checkpoints (fail-closed)
    // -----------------------------------------------------------------------
    {
        let mut passed = 0usize;
        for i in 0..20 {
            let now = OffsetDateTime::now_utc();
            let cp = CheckpointRecord {
                task_id: TaskId::from_uuid(Uuid::new_v4()),
                step_key: StepKey::new(format!("step-{i}")).unwrap(),
                attempt_epoch: AttemptEpoch::new(1),
                schema_version: 1,
                kind: CheckpointKind::Step,
                payload_ref: PayloadRef::Inline {
                    media_type: "application/json".into(),
                    body: "{}".into(),
                },
                payload_digest: digest_a(),
                request_digest: None,
                cost_nano_usd: NanoUsd::ZERO,
                created_at: now,
            };

            if i % 2 == 0 {
                let err = cp.validate_for_resume(1, &digest_b()).unwrap_err();
                assert_eq!(err.code(), "CHECKPOINT_CORRUPT");
                assert!(!err.is_retryable());
            } else {
                let err = cp.validate_for_resume(2, &digest_a()).unwrap_err();
                assert_eq!(err.code(), "CHECKPOINT_INCOMPATIBLE");
                assert!(!err.is_retryable());
            }
            passed += 1;
        }
        categories.push(CategoryStats {
            category: "corrupt_or_incompatible_checkpoints",
            total: 20,
            passed,
            failed: 20 - passed,
        });
    }

    let total_scenarios: usize = categories.iter().map(|c| c.total).sum();
    let total_passed: usize = categories.iter().map(|c| c.passed).sum();
    let total_failed: usize = categories.iter().map(|c| c.failed).sum();

    let report = ChaosReport {
        seed,
        total_scenarios,
        total_passed,
        total_failed,
        categories,
    };

    let report_json = serde_json::to_string_pretty(&report).unwrap();
    println!("=== ORBIT Chaos Report ===\n{report_json}");

    let report_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("chaos_report.json");
    let _ = std::fs::write(&report_path, &report_json);

    assert!(total_scenarios >= 100);
    assert_eq!(total_failed, 0);
    assert_eq!(total_passed, total_scenarios);
}
