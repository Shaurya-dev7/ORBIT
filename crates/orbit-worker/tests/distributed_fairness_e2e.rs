use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
    ContentDigest, GrantId, IdempotencyKey, TaskState, TaskTransitionTrigger, TenantId,
    TenantQuota, TenantRecord, TenantStatus, WildcardPolicy, WorkflowId,
};
use orbit_state::{SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, SchedulerConfig, Supervisor, SupervisorConfig};
use serde_json::json;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[tokio::test]
async fn two_supervisors_sharing_store_enforce_cluster_wide_tenant_cap() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("fairness.db"), false)
            .await
            .unwrap(),
    );
    let now = OffsetDateTime::now_utc();

    let tenant_a = TenantId::new("tenant_a").unwrap();
    let tenant_b = TenantId::new("tenant_b").unwrap();
    for tid in [&tenant_a, &tenant_b] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: tid.clone(),
                display_name: tid.to_string(),
                status: TenantStatus::Active,
                quota: TenantQuota::default(),
                created_at: now,
            })
            .await
            .unwrap();
    }

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::fs_read("/workspace", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: Default::default(),
    })
    .unwrap();

    let agent_a = AgentId::from_uuid(Uuid::new_v4());
    let agent_b = AgentId::from_uuid(Uuid::new_v4());
    for (aid, tid, name) in [
        (agent_a, &tenant_a, "worker-a"),
        (agent_b, &tenant_b, "worker-b"),
    ] {
        store
            .register_agent(&AgentSpec {
                agent_id: aid,
                version: "1.0.0".into(),
                name: name.into(),
                runtime: "mock".into(),
                entrypoint: "orbit_mock_worker".into(),
                capability_ceiling: caps.clone(),
                default_budget: BudgetLimits::default(),
                checkpoint_schema_version: 1,
                status: AgentStatus::Active,
                created_at: now,
            })
            .await
            .unwrap();
        store.set_agent_tenant(aid, "1.0.0", tid).await.unwrap();
    }

    let wf_a = WorkflowId::from_uuid(Uuid::new_v4());
    let wf_b = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_a, &BudgetLimits::default(), now)
        .await
        .unwrap();
    store.set_workflow_tenant(wf_a, &tenant_a).await.unwrap();
    store
        .ensure_workflow(wf_b, &BudgetLimits::default(), now)
        .await
        .unwrap();
    store.set_workflow_tenant(wf_b, &tenant_b).await.unwrap();

    // Submit 6 tasks for tenant_a (with 250ms mock sleep) and 2 for tenant_b (fast 10ms)
    let mut all_tasks = Vec::new();
    for i in 0..6 {
        let tid = orbit_core::TaskId::from_uuid(Uuid::new_v4());
        let mut task_caps = CapabilitySet::new();
        task_caps
            .insert(CapabilityGrant::new(
                GrantId::from_uuid(Uuid::new_v4()),
                Capability::fs_read("/workspace", WildcardPolicy::Deny).unwrap(),
                now + time::Duration::hours(1),
            ))
            .unwrap();
        store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf_a,
                agent_id: agent_a,
                agent_version: "1.0.0".into(),
                priority: "normal".into(),
                idempotency_key: IdempotencyKey::new(format!("ta-{i}")).unwrap(),
                request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
                input_json: json!({ "sleep_ms": 250 }),
                requested_caps: task_caps,
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: vec![],
                now,
            })
            .await
            .unwrap();
        store.set_task_tenant(tid, &tenant_a).await.unwrap();
        store
            .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
            .await
            .unwrap();
        all_tasks.push(tid);
    }
    let mut b_tasks = Vec::new();
    for i in 0..2 {
        let tid = orbit_core::TaskId::from_uuid(Uuid::new_v4());
        let mut task_caps = CapabilitySet::new();
        task_caps
            .insert(CapabilityGrant::new(
                GrantId::from_uuid(Uuid::new_v4()),
                Capability::fs_read("/workspace", WildcardPolicy::Deny).unwrap(),
                now + time::Duration::hours(1),
            ))
            .unwrap();
        store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf_b,
                agent_id: agent_b,
                agent_version: "1.0.0".into(),
                priority: "normal".into(),
                idempotency_key: IdempotencyKey::new(format!("tb-{i}")).unwrap(),
                request_digest: ContentDigest::new("b".repeat(64)).unwrap(),
                input_json: json!({ "sleep_ms": 10 }),
                requested_caps: task_caps,
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: vec![],
                now,
            })
            .await
            .unwrap();
        store.set_task_tenant(tid, &tenant_b).await.unwrap();
        store
            .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
            .await
            .unwrap();
        b_tasks.push(tid);
        all_tasks.push(tid);
    }

    // Spawn two independent Supervisors sharing the exact same store with max_tenant_concurrency = 2
    let worker_bin = std::path::PathBuf::from(env!("CARGO_BIN_EXE_orbit_mock_worker"));
    let mut cfg1 = SupervisorConfig::new(
        worker_bin.clone(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    cfg1.scheduler = SchedulerConfig {
        max_global_concurrency: 4,
        max_per_agent_concurrency: 4,
    };
    cfg1.max_tenant_concurrency = Some(2);
    cfg1.max_per_workflow_concurrency = Some(6);
    cfg1.warm_pool_enabled = false;
    cfg1.tick_interval = Duration::from_millis(20);

    let mut cfg2 = cfg1.clone();
    cfg2.ipc_address = default_ipc_address(dir.path(), Uuid::new_v4());

    let sup1 = Arc::new(Supervisor::new(Arc::clone(&store), cfg1));
    let sup2 = Arc::new(Supervisor::new(Arc::clone(&store), cfg2));
    let shutdown = CancellationToken::new();
    let s1 = tokio::spawn({
        let sup = Arc::clone(&sup1);
        let tok = shutdown.clone();
        async move { sup.run(tok).await }
    });
    let s2 = tokio::spawn({
        let sup = Arc::clone(&sup2);
        let tok = shutdown.clone();
        async move { sup.run(tok).await }
    });

    // Poll grouped running counts while tasks execute: tenant_a must NEVER exceed 2
    let mut max_tenant_a_running = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let grouped = store.count_running_tasks_grouped().await.unwrap();
        let ta_running = *grouped.by_tenant.get(&tenant_a).unwrap_or(&0);
        max_tenant_a_running = max_tenant_a_running.max(ta_running);
        assert!(
            ta_running <= 2,
            "tenant_a exceeded cluster cap 2 across two supervisors: {ta_running}"
        );

        let mut all_done = true;
        for tid in &all_tasks {
            if let Some(st) = store.get_task(*tid).await.unwrap() {
                if st.record.state != TaskState::Completed {
                    all_done = false;
                    break;
                }
            }
        }
        if all_done || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    shutdown.cancel();
    let _ = s1.await;
    let _ = s2.await;

    for tid in &all_tasks {
        let st = store.get_task(*tid).await.unwrap().unwrap();
        assert_eq!(
            st.record.state,
            TaskState::Completed,
            "task {tid} incomplete"
        );
    }
    assert!(
        max_tenant_a_running <= 2,
        "observed max_tenant_a_running={max_tenant_a_running} > 2"
    );
}
