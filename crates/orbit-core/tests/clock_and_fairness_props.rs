use std::collections::HashMap;
use std::time::Instant;

use orbit_core::{
    can_acquire_lease, effective_priority, validate_http_push_entrypoint, AttemptEpoch,
    AuthorizationDecision, Capability, CapabilityGrant, CapabilitySet, DrrScheduler,
    EffectiveCircuitState, FairnessConfig, GrantId, LeaseRecord, OrbitClock, ParsedRateLimitHint,
    ProviderHealthConfig, ProviderHealthState, QueuedTaskCandidate, TaskId, TaskPriority, TenantId,
    UpstreamErrorKind, VirtualClock, WildcardPolicy, WorkerSlot, WorkflowId,
};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

#[test]
fn virtual_clock_skips_30_days_in_milliseconds_for_leases_caps_cooldowns_and_deadlines() {
    let t0 = OffsetDateTime::from_unix_timestamp(1_790_000_000).unwrap();
    let clock = VirtualClock::new(t0);
    let wall_start = Instant::now();

    // 1. Active lease held by task_a (TTL 1 hour)
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_a = TaskId::from_uuid(Uuid::new_v4());
    let task_b = TaskId::from_uuid(Uuid::new_v4());
    let lease = LeaseRecord {
        resource_key: "repo:lock".to_string(),
        workflow_id: wf_id,
        holder_task_id: task_a,
        attempt_epoch: AttemptEpoch::new(1),
        fencing_token: 1,
        acquired_at: clock.now(),
        expires_at: clock.now() + Duration::hours(1),
    };
    assert!(can_acquire_lease(
        Some(&lease),
        "repo:lock",
        task_b,
        AttemptEpoch::new(1),
        clock.now(),
    )
    .is_err());

    // 2. Active capability grant (TTL 7 days)
    let mut caps = CapabilitySet::new();
    let cap = Capability::fs_read("/workspace/*", WildcardPolicy::Deny).unwrap();
    caps.insert(CapabilityGrant::new(
        GrantId::from_uuid(Uuid::new_v4()),
        cap.clone(),
        clock.now() + Duration::days(7),
    ))
    .unwrap();
    let req_cap = Capability::fs_read("/workspace/main.rs", WildcardPolicy::Deny).unwrap();
    assert!(caps.authorize(&req_cap, clock.now()).is_allowed());

    // 3. Open provider 429 cooldown (300s)
    let cfg = ProviderHealthConfig::default();
    let mut health = ProviderHealthState::new("nvidia", &cfg);
    health.record_failure(
        UpstreamErrorKind::RateLimited,
        &ParsedRateLimitHint {
            retry_after_secs: Some(300),
            remaining_requests: None,
            remaining_tokens: None,
            reset_after_secs: None,
        },
        &cfg,
        clock.now(),
    );
    assert_eq!(
        health.effective_state(clock.now()),
        EffectiveCircuitState::Open
    );

    // 4. Deadline boost: task with deadline in 30 days + 15s is Normal now, High after 30-day jump
    let deadline = clock.now() + Duration::days(30) + Duration::seconds(15);
    assert_eq!(
        effective_priority(TaskPriority::Normal, Some(deadline), clock.now(), 30),
        TaskPriority::Normal
    );

    // Jump 30 days forward in zero wall-clock sleep!
    let t_after = clock.advance(Duration::days(30));
    assert_eq!(t_after, t0 + Duration::days(30));

    // Lease expired -> task_b acquires with bumped fencing token 2
    assert_eq!(
        can_acquire_lease(
            Some(&lease),
            "repo:lock",
            task_b,
            AttemptEpoch::new(1),
            clock.now(),
        )
        .unwrap(),
        2
    );

    // Capability expired -> fails closed
    assert!(matches!(
        caps.authorize(&req_cap, clock.now()),
        AuthorizationDecision::Denied { .. }
    ));

    // Cooldown expired -> HalfOpen probe ready
    assert_eq!(
        health.effective_state(clock.now()),
        EffectiveCircuitState::HalfOpen
    );

    // Deadline within 15s <= 30s window -> boosted to High
    assert_eq!(
        effective_priority(TaskPriority::Normal, Some(deadline), clock.now(), 30),
        TaskPriority::High
    );

    assert!(
        wall_start.elapsed().as_millis() < 200,
        "30-day virtual clock jump must complete without sleeping"
    );
}

#[test]
fn cluster_aware_drr_enforces_max_tenant_concurrency_without_starving_other_tenants() {
    let now = OffsetDateTime::from_unix_timestamp(1_790_000_000).unwrap();
    let tenant_a = TenantId::new("tenant_a").unwrap();
    let tenant_b = TenantId::new("tenant_b").unwrap();
    let agent_id = orbit_core::AgentId::from_uuid(Uuid::new_v4());

    let mut queued = Vec::new();
    let mut candidate_tenants = HashMap::new();
    for i in 0..4 {
        let tid = TaskId::from_uuid(Uuid::new_v4());
        candidate_tenants.insert(
            tid,
            if i < 3 {
                tenant_a.clone()
            } else {
                tenant_b.clone()
            },
        );
        queued.push(QueuedTaskCandidate {
            task_id: tid,
            workflow_id: WorkflowId::from_uuid(Uuid::new_v4()),
            agent_id,
            priority: TaskPriority::Normal,
            created_at: now + Duration::seconds(i),
            deadline_at: None,
            required_tags: vec![],
            runtime: "mock".to_string(),
        });
    }

    let mut running_by_tenant = HashMap::new();
    // Another replica already runs 2 tasks for tenant_a (at cap = 2)
    running_by_tenant.insert(tenant_a.clone(), 2);

    let mut workers = vec![WorkerSlot {
        worker_id: None,
        runtime_key: "mock".to_string(),
        capabilities_tags: vec![],
        free_slots: 10,
    }];
    let fairness = FairnessConfig {
        max_global_concurrency: 10,
        max_per_workflow_concurrency: 10,
        max_per_agent_concurrency: 10,
        max_tenant_concurrency: Some(2),
        ..Default::default()
    };

    let mut drr = DrrScheduler::new();
    let out = drr.select_dispatches_cluster_aware(
        &[],
        &queued,
        &mut workers,
        true,
        &fairness,
        &running_by_tenant,
        &HashMap::new(),
        &candidate_tenants,
        now,
    );

    assert_eq!(out.dispatches.len(), 1);
    assert_eq!(out.dispatches[0].task_id, queued[3].task_id);
}

#[test]
fn validate_http_push_entrypoint_blocks_imds_and_private_targets() {
    for bad in [
        "ftp://example.com/hook",
        "http://169.254.169.254/latest/meta-data/",
        "http://169.254.170.2/v2/credentials",
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://100.100.100.200/latest/meta-data/",
        "https://user:pass@example.com/hook",
    ] {
        assert_eq!(
            validate_http_push_entrypoint(bad, true).unwrap_err().code(),
            "SANDBOX_POLICY_VIOLATION",
            "expected IMDS/invalid URL '{bad}' to be blocked"
        );
    }

    assert!(validate_http_push_entrypoint("http://127.0.0.1:8080/hook", true).is_ok());
    assert!(validate_http_push_entrypoint("http://127.0.0.1:8080/hook", false).is_err());
    assert!(validate_http_push_entrypoint("https://10.0.0.5/hook", false).is_err());
    assert!(validate_http_push_entrypoint("https://agent.example.com/run", false).is_ok());
}
