//! Backend-agnostic `StateStore` conformance suite verifying Phase 1–4 kernel invariants
//! across `SqliteStore` (always executed) and `PostgresStore` (executed when
//! `ORBIT_TEST_POSTGRES_URL` is configured, e.g., in CI or local Docker Compose).

use std::sync::Arc;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetDelta, BudgetLimits, Capability,
    CapabilityGrant, CapabilitySet, ConflictPolicy, ContentDigest, CoreError, EffectId,
    EffectRecord, EffectStatus, GrantId, IdempotencyKey, ModelCapability, ModelCostTier,
    ModelHealthStatus, ModelSpec, NanoUsd, StateAcl, StateScope, TaintState, TaskId, TaskState,
    TaskTransitionTrigger, TenantId, ToolId, ToolKind, ToolReplayPolicy, ToolSideEffectClass,
    ToolSpec, ToolTrustLevel, WildcardPolicy, WorkflowId,
};
use orbit_state::{
    AcquireLeaseParams, CreateBarrierParams, DagNodeInsertParams, DeleteStateParams,
    PostgresConfig, PostgresStore, ReadStateParams, ReceiveMailboxParams, SendMailboxMessageParams,
    SqliteConfig, SqliteStore, StateCallerContext, StateError, StateStore, StateTxOperation,
    StateTxParams, SubmitDagParams, SubmitTaskParams, SubscribeTopicParams, WriteStateParams,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use time::{Duration as TimeDuration, OffsetDateTime};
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
            expires_at: now + TimeDuration::days(365),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_read("workflow.*", WildcardPolicy::AllowExplicit)
                .unwrap(),
            expires_at: now + TimeDuration::days(365),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_write("workflow.*", WildcardPolicy::AllowExplicit)
                .unwrap(),
            expires_at: now + TimeDuration::days(365),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    AgentSpec {
        agent_id: AgentId::from_uuid(Uuid::new_v4()),
        version: "1.0.0".to_string(),
        name: "conformance-agent".to_string(),
        runtime: "mock".to_string(),
        entrypoint: "mock".to_string(),
        capability_ceiling: ceiling,
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: now,
    }
}

async fn run_full_conformance<S: StateStore + 'static>(store: Arc<S>) {
    let now = OffsetDateTime::now_utc();
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let agent = test_agent(now);

    // 1. Agent registration + idempotent task submit + INV-02 zombie fencing
    store.register_agent(&agent).await.unwrap();
    assert!(store
        .get_agent(agent.agent_id, "1.0.0")
        .await
        .unwrap()
        .is_some());

    store
        .ensure_workflow(
            wf,
            &BudgetLimits {
                cost_nano_usd: Some(NanoUsd::try_from_u64(1_000_000).unwrap()),
                ..Default::default()
            },
            now,
        )
        .await
        .unwrap();

    let t1_id = TaskId::from_uuid(Uuid::new_v4());
    let idem = IdempotencyKey::new("conf-task-1").unwrap();
    let req_dig = digest("conf-task-1");
    let t1 = store
        .submit_task(SubmitTaskParams {
            task_id: t1_id,
            workflow_id: wf,
            agent_id: agent.agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "high".to_string(),
            idempotency_key: idem.clone(),
            request_digest: req_dig.clone(),
            input_json: json!({ "ok": true }),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    assert_eq!(t1.record.state, TaskState::Created);
    assert_eq!(t1.record.attempt_epoch, AttemptEpoch::new(0));

    // Re-submit idempotently returns the same task_id
    let t1_dup = store
        .submit_task(SubmitTaskParams {
            task_id: TaskId::from_uuid(Uuid::new_v4()),
            workflow_id: wf,
            agent_id: agent.agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "high".to_string(),
            idempotency_key: idem,
            request_digest: req_dig,
            input_json: json!({ "ok": true }),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    assert_eq!(t1_dup.record.id, t1_id);

    // Created -> Queued -> Running increments epoch to 1
    let queued = store
        .transition_task(t1_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    assert_eq!(queued.state, TaskState::Queued);
    let running = store
        .transition_task(t1_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    assert_eq!(running.attempt_epoch, AttemptEpoch::new(1));

    // Stale epoch 0 rejected
    let stale_err = store
        .complete_task_fenced(t1_id, AttemptEpoch::new(0), json!({}), now)
        .await
        .unwrap_err();
    assert!(matches!(
        stale_err,
        StateError::Core(CoreError::StaleEpoch { .. })
    ));

    // 2. INV-05: IN_FLIGHT -> OUTCOME_UNKNOWN reconciliation
    let eff = EffectRecord {
        effect_id: EffectId::from_uuid(Uuid::new_v4()),
        task_id: t1_id,
        attempt_epoch: AttemptEpoch::new(1),
        capability: Capability::net_egress("api.example.com", WildcardPolicy::Deny).unwrap(),
        idempotency_key: IdempotencyKey::new(format!("eff-{t1_id}")).unwrap(),
        request_digest: digest("eff-req"),
        status: EffectStatus::Pending,
        receipt_ref: None,
        resolution_source: None,
        updated_at: now,
    };
    store.begin_effect(&eff, now).await.unwrap();
    let rec = store.reconcile_on_startup(now).await.unwrap();
    assert!(rec.effects_marked_unknown >= 1);
    assert!(store
        .workflow_outcome_unknown_effect(wf)
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        store.get_task(t1_id).await.unwrap().unwrap().record.state,
        TaskState::Paused
    );

    // 3. DAG + Barrier + Lease
    let n1 = TaskId::from_uuid(Uuid::new_v4());
    let n2 = TaskId::from_uuid(Uuid::new_v4());
    let dag = store
        .submit_dag(SubmitDagParams {
            workflow_id: wf,
            failure_policy: orbit_core::DagFailurePolicy::FailFast,
            nodes: vec![
                DagNodeInsertParams {
                    task_id: n1,
                    node_key: "root".to_string(),
                    agent_id: agent.agent_id,
                    agent_version: "1.0.0".to_string(),
                    priority: "normal".to_string(),
                    idempotency_key: IdempotencyKey::new(format!("dag-n1-{n1}")).unwrap(),
                    request_digest: digest("n1"),
                    input_json: json!({}),
                    depends_on: vec![],
                    requested_caps: CapabilitySet::new(),
                    budget_limits: BudgetLimits::default(),
                    deadline_at: None,
                    required_tags: vec![],
                },
                DagNodeInsertParams {
                    task_id: n2,
                    node_key: "child".to_string(),
                    agent_id: agent.agent_id,
                    agent_version: "1.0.0".to_string(),
                    priority: "normal".to_string(),
                    idempotency_key: IdempotencyKey::new(format!("dag-n2-{n2}")).unwrap(),
                    request_digest: digest("n2"),
                    input_json: json!({}),
                    depends_on: vec!["root".to_string()],
                    requested_caps: {
                        let mut caps = CapabilitySet::new();
                        caps.insert(CapabilityGrant {
                            id: GrantId::from_uuid(Uuid::new_v4()),
                            capability: Capability::state_read(
                                "workflow.*",
                                WildcardPolicy::AllowExplicit,
                            )
                            .unwrap(),
                            expires_at: now + TimeDuration::days(1),
                            revoked: false,
                            bound_params: std::collections::BTreeMap::new(),
                        })
                        .unwrap();
                        caps.insert(CapabilityGrant {
                            id: GrantId::from_uuid(Uuid::new_v4()),
                            capability: Capability::state_write(
                                "workflow.*",
                                WildcardPolicy::AllowExplicit,
                            )
                            .unwrap(),
                            expires_at: now + TimeDuration::days(1),
                            revoked: false,
                            bound_params: std::collections::BTreeMap::new(),
                        })
                        .unwrap();
                        caps
                    },
                    budget_limits: BudgetLimits::default(),
                    deadline_at: None,
                    required_tags: vec![],
                },
            ],
            traceparent: None,
            now,
        })
        .await
        .unwrap();
    assert_eq!(dag.root_task_ids, vec![n1]);
    assert_eq!(dag.waiting_task_ids, vec![n2]);

    let n1_run = store
        .transition_task(n1, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    store
        .complete_task_fenced(n1, n1_run.attempt_epoch, json!({ "done": 1 }), now)
        .await
        .unwrap();
    let sync_rep = store.reconcile_dag_and_barriers(now).await.unwrap();
    assert!(sync_rep.tasks_unblocked >= 1);
    assert_eq!(
        store.get_task(n2).await.unwrap().unwrap().record.state,
        TaskState::Queued
    );

    let n2_run = store
        .transition_task(n2, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    let lease = store
        .acquire_lease(AcquireLeaseParams {
            resource_key: format!("res-{wf}"),
            task_id: n2,
            attempt_epoch: n2_run.attempt_epoch,
            ttl_seconds: 30,
            now,
        })
        .await
        .unwrap();
    assert_eq!(lease.fencing_token, 1);

    let barrier = store
        .create_barrier(CreateBarrierParams {
            barrier_id: orbit_core::BarrierId::from_uuid(Uuid::new_v4()),
            owner_task_id: n2,
            owner_epoch: n2_run.attempt_epoch,
            barrier_key: Some("b1".to_string()),
            watched_task_ids: vec![n1],
            quorum_count: 1,
            on_timeout: orbit_core::BarrierTimeoutPolicy::ProceedWithCompleted,
            timeout_at: None,
            now,
        })
        .await
        .unwrap();
    assert_eq!(barrier.quorum_count, 1);
    let _ = store.reconcile_dag_and_barriers(now).await.unwrap();
    let n2_after_b = store.get_task(n2).await.unwrap().unwrap();
    let n2_active = if n2_after_b.record.state == TaskState::Queued {
        store
            .transition_task(n2, TaskTransitionTrigger::Dispatched, None, now)
            .await
            .unwrap()
    } else {
        n2_after_b.record
    };

    // 4. 16-writer concurrent shared_state CAS race (0 silent clobbers) + state_tx rollback
    let caller = StateCallerContext {
        task_id: Some(n2),
        attempt_epoch: Some(n2_active.attempt_epoch),
        principals: vec!["*".to_string()],
    };
    let acl = StateAcl {
        owner: "*".to_string(),
        readers: vec!["*".to_string()],
        writers: vec!["*".to_string()],
    };
    store
        .write_shared_state(WriteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "counter".to_string(),
            value: json!({ "count": 0 }),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::RejectStale),
            acl: Some(acl.clone()),
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: Vec::new(),
            embedding: None,
            embedding_model: None,
            tenant_id: None,
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap();

    let mut handles = Vec::new();
    for _ in 0..16 {
        let s = Arc::clone(&store);
        let c = caller.clone();
        let a = acl.clone();
        handles.push(tokio::spawn(async move {
            loop {
                let cur = s
                    .read_shared_state(ReadStateParams {
                        scope: StateScope::Workflow,
                        scope_id: wf.as_uuid().to_string(),
                        key: "counter".to_string(),
                        tenant_id: None,
                        caller: c.clone(),
                        now,
                    })
                    .await
                    .unwrap()
                    .unwrap();
                let count = cur.value["count"].as_u64().unwrap_or(0);
                let res = s
                    .write_shared_state(WriteStateParams {
                        scope: StateScope::Workflow,
                        scope_id: wf.as_uuid().to_string(),
                        key: "counter".to_string(),
                        value: json!({ "count": count + 1 }),
                        expected_version: cur.version,
                        conflict_policy: Some(ConflictPolicy::RejectStale),
                        acl: Some(a.clone()),
                        base_value: None,
                        ttl_seconds: None,
                        summary: None,
                        tags: Vec::new(),
                        embedding: None,
                        embedding_model: None,
                        tenant_id: None,
                        caller: c.clone(),
                        now,
                    })
                    .await;
                if res.is_ok() {
                    break;
                }
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let final_cnt = store
        .read_shared_state(ReadStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "counter".to_string(),
            tenant_id: None,
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(final_cnt.value["count"], json!(16));

    // state_tx rollback on stale second operation
    let tx_err = store
        .commit_state_transaction(StateTxParams {
            operations: vec![
                StateTxOperation::Put {
                    scope: StateScope::Workflow,
                    scope_id: wf.as_uuid().to_string(),
                    key: "rollback_probe".to_string(),
                    value: json!({ "bad": true }),
                    expected_version: 0,
                    conflict_policy: Some(ConflictPolicy::RejectStale),
                    acl: Some(acl),
                    base_value: None,
                    ttl_seconds: None,
                    summary: None,
                    tags: Vec::new(),
                },
                StateTxOperation::Delete {
                    scope: StateScope::Workflow,
                    scope_id: wf.as_uuid().to_string(),
                    key: "counter".to_string(),
                    expected_version: Some(9999),
                },
            ],
            tenant_id: None,
            caller: caller.clone(),
            now,
        })
        .await;
    assert!(tx_err.is_err());
    assert!(store
        .read_shared_state(ReadStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "rollback_probe".to_string(),
            tenant_id: None,
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap()
        .is_none());
    store
        .delete_shared_state(DeleteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "counter".to_string(),
            expected_version: None,
            tenant_id: None,
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap();

    // Smart Shared-Memory Search conformance: ranking, tags, >8KiB offload, ACL zero-leak
    let big_body = format!("detailed circuit breaker analysis {}", "x".repeat(9000));
    store
        .write_shared_state(WriteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "cb_analysis".to_string(),
            value: json!({ "report": big_body }),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::RejectStale),
            acl: Some(StateAcl {
                owner: n2.as_uuid().to_string(),
                readers: vec!["*".to_string()],
                writers: vec!["*".to_string()],
            }),
            base_value: None,
            ttl_seconds: None,
            summary: Some("Peak-EWMA circuit breaker analysis".to_string()),
            tags: vec!["routing".to_string(), "ewma".to_string()],
            embedding: None,
            embedding_model: None,
            tenant_id: Some(TenantId::default_tenant()),
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap();

    store
        .write_shared_state(WriteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "secret_only".to_string(),
            value: json!({ "secret": "circuit breaker secret token" }),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::RejectStale),
            acl: Some(StateAcl {
                owner: "only-owner-principal".to_string(),
                readers: vec![],
                writers: vec![],
            }),
            base_value: None,
            ttl_seconds: None,
            summary: Some("Secret circuit breaker token".to_string()),
            tags: vec!["secret".to_string()],
            embedding: None,
            embedding_model: None,
            tenant_id: Some(TenantId::default_tenant()),
            caller: StateCallerContext {
                task_id: None,
                attempt_epoch: None,
                principals: vec!["only-owner-principal".to_string()],
            },
            now,
        })
        .await
        .unwrap();

    let search_res = store
        .search_shared_state(orbit_state::SearchSharedStateParams {
            tenant_id: TenantId::default_tenant(),
            query: "circuit breaker".to_string(),
            scope_kind: Some(StateScope::Workflow),
            scope_id: Some(wf.as_uuid().to_string()),
            tags: vec!["ewma".to_string()],
            limit: 10,
            include_snippet: true,
            include_expired: false,
            hydrate_top_k: Some(1),
            max_hydrated_bytes: Some(256),
            query_embedding: None,
            rrf_k: None,
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap();
    assert_eq!(search_res.total_hits, 1);
    assert_eq!(search_res.hits[0].key, "cb_analysis");
    assert!(search_res.hits[0].byte_len > 8192);

    // Zero-leakage ACL check for secret_only
    let secret_search = store
        .search_shared_state(orbit_state::SearchSharedStateParams {
            tenant_id: TenantId::default_tenant(),
            query: "secret".to_string(),
            scope_kind: Some(StateScope::Workflow),
            scope_id: Some(wf.as_uuid().to_string()),
            tags: vec!["secret".to_string()],
            limit: 10,
            include_snippet: true,
            include_expired: false,
            hydrate_top_k: Some(2),
            max_hydrated_bytes: None,
            query_embedding: None,
            rrf_k: None,
            caller,
            now,
        })
        .await
        .unwrap();
    assert_eq!(secret_search.total_hits, 0);

    // 5. Mailbox + Pub-Sub + Tool + Model + Cache
    store
        .subscribe_topic(SubscribeTopicParams {
            workflow_id: Some(wf),
            task_id: Some(n2),
            attempt_epoch: Some(n2_active.attempt_epoch),
            topic: "events.test".to_string(),
            mailbox_id: "inbox_a".to_string(),
            now,
        })
        .await
        .unwrap();
    let msg = store
        .send_mailbox_message(SendMailboxMessageParams {
            sender_task_id: n2,
            sender_epoch: n2_active.attempt_epoch,
            recipient_mailbox: "inbox_a".to_string(),
            message_type: "ping".to_string(),
            schema_version: 1,
            payload: json!({ "hello": "world" }),
            payload_schema: None,
            idempotency_key: None,
            max_deliveries: 2,
            ttl_seconds: Some(60),
            now,
        })
        .await
        .unwrap();
    let recv = store
        .receive_mailbox_messages(ReceiveMailboxParams {
            reader_task_id: n2,
            reader_epoch: n2_active.attempt_epoch,
            workflow_id: Some(wf),
            mailbox_id: "inbox_a".to_string(),
            limit: 10,
            now,
        })
        .await
        .unwrap();
    assert_eq!(recv.len(), 1);
    store
        .ack_mailbox_message(msg.message_id, n2, n2_active.attempt_epoch, now)
        .await
        .unwrap();

    let tool = ToolSpec {
        tool_id: ToolId::from_uuid(Uuid::new_v4()),
        name: format!("tool-{wf}"),
        kind: ToolKind::Mcp,
        description: "conformance tool".to_string(),
        input_schema_json: json!({ "type": "object" }).to_string(),
        pinned_definition_digest: digest("tool-v1"),
        trust_level: ToolTrustLevel::Trusted,
        side_effect_class: ToolSideEffectClass::ReadOnly,
        default_replay_policy: ToolReplayPolicy::Replay,
        endpoint_url: Some("http://127.0.0.1:9999/mcp".to_string()),
        root_dir: None,
        quarantined: false,
        timeout_ms: 1000,
        sandbox_policy: None,
        wasm_artifact_ref: None,
        created_at: now,
    };
    store.register_tool(&tool).await.unwrap();
    store.quarantine_tool(tool.tool_id, now).await.unwrap();
    assert!(
        store
            .get_tool_by_id(tool.tool_id)
            .await
            .unwrap()
            .unwrap()
            .quarantined
    );
    store
        .approve_tool_pin(tool.tool_id, &digest("tool-v2"), now)
        .await
        .unwrap();
    assert!(
        !store
            .get_tool_by_id(tool.tool_id)
            .await
            .unwrap()
            .unwrap()
            .quarantined
    );

    store
        .update_task_taint(
            n1,
            &TaintState::Tainted {
                sources: vec!["untrusted".to_string()],
            },
            now,
        )
        .await
        .unwrap();
    assert!(store
        .get_task(n1)
        .await
        .unwrap()
        .unwrap()
        .taint_state
        .is_tainted());

    let model = ModelSpec {
        model_id: format!("model-{wf}"),
        provider: "mock".to_string(),
        display_name: "Conformance Model".to_string(),
        capabilities: vec![ModelCapability::Coding],
        context_window_tokens: 32_768,
        cost_tier: ModelCostTier::Standard,
        input_nano_usd_per_token: 100,
        output_nano_usd_per_token: 200,
        expected_latency_ms: 50,
        health: ModelHealthStatus::Healthy,
        enabled: true,
        upstream_model_id: Some("upstream-slug".to_string()),
    };
    let stored_model = store.register_model(&model, now).await.unwrap();
    assert_eq!(
        stored_model.spec.upstream_model_id.as_deref(),
        Some("upstream-slug")
    );
    assert!(store.get_model(&model.model_id).await.unwrap().is_some());

    // Provider CRUD + built-in deletion guard
    let tenant = orbit_core::TenantId::default_tenant();
    let custom_provider = orbit_core::ProviderSpec {
        provider_id: "custom-local".to_string(),
        display_name: "Custom Local".to_string(),
        protocol: orbit_core::ProviderProtocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:9999/v1".to_string(),
        env_api_key_names: vec![],
        secret_prefixes: vec![],
        auth_scheme: orbit_core::ProviderAuthScheme::None,
        default_headers: std::collections::BTreeMap::new(),
        quirks: orbit_core::ProviderQuirks::default(),
        default_rpm: Some(120),
        default_tpm: Some(250_000),
        enabled: true,
        builtin: false,
    };
    store
        .upsert_provider(&tenant, &custom_provider, now)
        .await
        .unwrap();
    let fetched = store
        .get_provider("custom-local")
        .await
        .unwrap()
        .expect("provider persisted");
    assert_eq!(fetched.spec.base_url, "http://127.0.0.1:9999/v1");
    assert_eq!(fetched.spec.default_rpm, Some(120));
    assert!(!store
        .list_providers(Some(&tenant))
        .await
        .unwrap()
        .is_empty());
    assert!(store.delete_provider("custom-local").await.unwrap());
    assert!(store.get_provider("custom-local").await.unwrap().is_none());

    // 11. Multi-term OR search ranking (SQLite FTS5 & PostgreSQL to_tsquery)
    let or_scope_id = format!("or-search-{}", Uuid::new_v4());
    for (k, summary) in [
        ("src_arxiv_only", "Academic preprint on arxiv reasoning"),
        ("src_github_only", "Open source github repository"),
        ("src_multi", "arxiv preprint with empirical benchmark table"),
    ] {
        store
            .write_shared_state(WriteStateParams {
                scope: StateScope::Workflow,
                scope_id: or_scope_id.clone(),
                key: k.to_string(),
                value: json!({ "note": summary }),
                expected_version: 0,
                conflict_policy: None,
                acl: Some(StateAcl {
                    owner: "conformance".to_string(),
                    readers: vec!["*".to_string()],
                    writers: vec!["*".to_string()],
                }),
                base_value: None,
                ttl_seconds: None,
                summary: Some(summary.to_string()),
                tags: vec![],
                embedding: None,
                embedding_model: None,
                tenant_id: Some(tenant.clone()),
                caller: StateCallerContext {
                    task_id: None,
                    attempt_epoch: None,
                    principals: vec!["conformance".to_string()],
                },
                now,
            })
            .await
            .unwrap();
    }
    let or_res = store
        .search_shared_state(orbit_state::SearchSharedStateParams {
            tenant_id: tenant.clone(),
            caller: StateCallerContext {
                principals: vec!["conformance".to_string()],
                task_id: None,
                attempt_epoch: None,
            },
            query: "arxiv openalex github benchmark".to_string(),
            scope_kind: Some(StateScope::Workflow),
            scope_id: Some(or_scope_id),
            tags: vec![],
            limit: 10,
            include_snippet: true,
            include_expired: false,
            hydrate_top_k: Some(2),
            max_hydrated_bytes: Some(256),
            query_embedding: None,
            rrf_k: None,
            now,
        })
        .await
        .unwrap();
    assert_eq!(or_res.hits.len(), 3, "multi-term OR must return all 3 hits");
    assert_eq!(
        or_res.hits[0].key, "src_multi",
        "multi-term match must rank #1"
    );
    assert!(
        or_res.hits[0].hydrated_value.is_some(),
        "top-2 hits must be hydrated in 1 RTT"
    );
    assert!(or_res.hits[1].hydrated_value.is_some());
    assert!(
        or_res.hits[2].hydrated_value.is_none(),
        "hit #3 beyond hydrate_top_k=2 must remain summary-only"
    );

    test_workspace_storm_occ_leases_and_quarantine(Arc::clone(&store)).await;
    test_receipts_keys_and_action_outcomes(Arc::clone(&store)).await;
    test_scoped_recovery_lineage_and_compensators(Arc::clone(&store)).await;
    test_worker_cards_conformance(Arc::clone(&store)).await;
    test_gatekeeper_tokens_conformance(Arc::clone(&store)).await;
    test_earned_autonomy_conformance(Arc::clone(&store)).await;
}

async fn test_workspace_storm_occ_leases_and_quarantine<S: StateStore + 'static>(store: Arc<S>) {
    let now = OffsetDateTime::now_utc();
    let tenant = TenantId::new("default").unwrap();
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let agent = test_agent(now);
    store.register_agent(&agent).await.unwrap();
    store
        .ensure_workflow_for_tenant(wf, &tenant, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let submit_running = |label: &str| {
        let store = Arc::clone(&store);
        let agent_id = agent.agent_id;
        let label = label.to_string();
        async move {
            let tid = TaskId::from_uuid(Uuid::new_v4());
            store
                .submit_task(SubmitTaskParams {
                    task_id: tid,
                    workflow_id: wf,
                    agent_id,
                    agent_version: "1.0.0".to_string(),
                    priority: "normal".to_string(),
                    idempotency_key: IdempotencyKey::new(format!("ws-{label}-{tid}")).unwrap(),
                    request_digest: digest(&label),
                    input_json: json!({ "label": label }),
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
            assert_eq!(running.state, TaskState::Running);
            (tid, running.attempt_epoch)
        }
    };

    let (task_a, epoch_a) = submit_running("task-a").await;
    let (task_b, epoch_b) = submit_running("task-b").await;

    // 1. Register workspace with AllowDevFallback.
    let ws_id = orbit_core::WorkspaceId::from_uuid(Uuid::new_v4());
    let ws = store
        .register_workspace(orbit_state::RegisterWorkspaceParams {
            workspace_id: ws_id,
            tenant_id: tenant.clone(),
            project_id: None,
            name: "storm-test-ws".to_string(),
            root_path: "/tmp/storm-test-ws".to_string(),
            enforcement_policy: orbit_core::WorkspaceEnforcementPolicy::AllowDevFallback,
            now,
        })
        .await
        .unwrap();
    assert_eq!(ws.workspace_id, ws_id);
    assert!(store.get_workspace(&tenant, ws_id).await.unwrap().is_some());
    assert!(store
        .list_workspaces_for_tenant(&tenant)
        .await
        .unwrap()
        .iter()
        .any(|w| w.workspace_id == ws_id));

    // 2. Task A reads src/schema.rs (v0) & commits src/schema.rs (v1).
    store
        .record_workspace_read(orbit_state::RecordWorkspaceReadParams {
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            task_id: task_a,
            attempt_epoch: epoch_a,
            rel_path: "src/schema.rs".to_string(),
            observed_version: 0,
            observed_sha256: None,
            now,
        })
        .await
        .unwrap();

    let commit_a1 = store
        .commit_workspace_patch_atomic(orbit_state::CommitWorkspacePatchParams {
            commit_id: Uuid::new_v4(),
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            task_id: task_a,
            attempt_epoch: epoch_a,
            sandbox_enforcement_tier: orbit_core::SandboxEnforcementTier::UnenforcedDev,
            ops: vec![orbit_core::WorkspacePatchOp::Upsert {
                rel_path: "src/schema.rs".to_string(),
                content_sha256: digest("schema-v1"),
                byte_len: 100,
                content_base64: None,
            }],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_artifact_ref: None,
            reservation_ttl_secs: 15,
            now,
        })
        .await
        .unwrap();
    match commit_a1 {
        orbit_state::CommitWorkspacePatchOutcome::Applied { updated_files, .. } => {
            assert_eq!(updated_files.len(), 1);
            assert_eq!(updated_files[0].rel_path, "src/schema.rs");
            assert_eq!(updated_files[0].file_version, 1);
        }
        other => panic!("expected Applied, got {other:?}"),
    }

    // 3. Task A reads src/schema.rs (v1); Task B reads v1 and commits src/schema.rs (v2).
    store
        .record_workspace_read(orbit_state::RecordWorkspaceReadParams {
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            task_id: task_a,
            attempt_epoch: epoch_a,
            rel_path: "src/schema.rs".to_string(),
            observed_version: 1,
            observed_sha256: Some(digest("schema-v1")),
            now,
        })
        .await
        .unwrap();
    store
        .record_workspace_read(orbit_state::RecordWorkspaceReadParams {
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            task_id: task_b,
            attempt_epoch: epoch_b,
            rel_path: "src/schema.rs".to_string(),
            observed_version: 1,
            observed_sha256: Some(digest("schema-v1")),
            now,
        })
        .await
        .unwrap();
    let commit_b1 = store
        .commit_workspace_patch_atomic(orbit_state::CommitWorkspacePatchParams {
            commit_id: Uuid::new_v4(),
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            task_id: task_b,
            attempt_epoch: epoch_b,
            sandbox_enforcement_tier: orbit_core::SandboxEnforcementTier::UnenforcedDev,
            ops: vec![orbit_core::WorkspacePatchOp::Upsert {
                rel_path: "src/schema.rs".to_string(),
                content_sha256: digest("schema-v2"),
                byte_len: 120,
                content_base64: None,
            }],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_artifact_ref: None,
            reservation_ttl_secs: 15,
            now,
        })
        .await
        .unwrap();
    assert!(matches!(
        commit_b1,
        orbit_state::CommitWorkspacePatchOutcome::Applied { .. }
    ));

    // 4. Task A attempts commit to untouched src/handler.rs -> Conflicted with StaleReadDependency,
    //    task transitions to Conflicted, and short reservation lease granted on workspace:<id>:src/handler.rs.
    let expected_lease_key = orbit_core::workspace_lease_resource_key(&ws_id, "src/handler.rs");
    let commit_a2 = store
        .commit_workspace_patch_atomic(orbit_state::CommitWorkspacePatchParams {
            commit_id: Uuid::new_v4(),
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            task_id: task_a,
            attempt_epoch: epoch_a,
            sandbox_enforcement_tier: orbit_core::SandboxEnforcementTier::UnenforcedDev,
            ops: vec![orbit_core::WorkspacePatchOp::Upsert {
                rel_path: "src/handler.rs".to_string(),
                content_sha256: digest("handler-v1"),
                byte_len: 64,
                content_base64: None,
            }],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_artifact_ref: None,
            reservation_ttl_secs: 15,
            now,
        })
        .await
        .unwrap();
    match commit_a2 {
        orbit_state::CommitWorkspacePatchOutcome::Conflicted {
            conflicts,
            current_files,
            granted_reservation_keys,
            reservation_expires_at,
            ..
        } => {
            assert!(conflicts.iter().any(|c| {
                c.rel_path == "src/schema.rs"
                    && c.kind == orbit_core::ConflictKind::StaleReadDependency
                    && c.expected_version == 1
                    && c.current_version == 2
            }));
            assert!(current_files
                .iter()
                .any(|f| f.rel_path == "src/schema.rs" && f.file_version == 2));
            assert_eq!(granted_reservation_keys, vec![expected_lease_key.clone()]);
            assert!(reservation_expires_at.is_some());
        }
        other => panic!("expected Conflicted, got {other:?}"),
    }
    assert_eq!(
        store.get_task(task_a).await.unwrap().unwrap().record.state,
        TaskState::Conflicted
    );
    assert!(store
        .list_leases()
        .await
        .unwrap()
        .iter()
        .any(|l| l.resource_key == expected_lease_key && l.holder_task_id == task_a));

    // 5. Stale epoch rejected with StaleEpoch.
    let stale_err = store
        .commit_workspace_patch_atomic(orbit_state::CommitWorkspacePatchParams {
            commit_id: Uuid::new_v4(),
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            task_id: task_a,
            attempt_epoch: AttemptEpoch::new(0),
            sandbox_enforcement_tier: orbit_core::SandboxEnforcementTier::UnenforcedDev,
            ops: vec![orbit_core::WorkspacePatchOp::Upsert {
                rel_path: "src/handler.rs".to_string(),
                content_sha256: digest("handler-stale"),
                byte_len: 10,
                content_base64: None,
            }],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_artifact_ref: None,
            reservation_ttl_secs: 15,
            now,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        stale_err,
        StateError::Core(CoreError::StaleEpoch { .. })
    ));

    // 6. Quarantine revokes workspace:* leases and blocks commits; clear returns task to Queued.
    let quarantined = store
        .quarantine_task_atomic(&tenant, task_a, "bypass detected", now)
        .await
        .unwrap();
    assert_eq!(quarantined.record.state, TaskState::Quarantined);
    assert!(!store
        .list_leases()
        .await
        .unwrap()
        .iter()
        .any(|l| l.resource_key == expected_lease_key));

    let q_err = store
        .commit_workspace_patch_atomic(orbit_state::CommitWorkspacePatchParams {
            commit_id: Uuid::new_v4(),
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            task_id: task_a,
            attempt_epoch: epoch_a,
            sandbox_enforcement_tier: orbit_core::SandboxEnforcementTier::UnenforcedDev,
            ops: vec![orbit_core::WorkspacePatchOp::Upsert {
                rel_path: "src/handler.rs".to_string(),
                content_sha256: digest("handler-q"),
                byte_len: 10,
                content_base64: None,
            }],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_artifact_ref: None,
            reservation_ttl_secs: 15,
            now,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        q_err,
        StateError::Core(CoreError::TaskQuarantined { .. })
    ));

    let cleared = store
        .clear_task_quarantine_atomic(&tenant, task_a, now)
        .await
        .unwrap();
    assert_eq!(cleared.record.state, TaskState::Queued);
    assert_eq!(cleared.record.attempt_epoch, epoch_a);
}

#[tokio::test]
async fn conformance_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("conformance.db");
    let store = Arc::new(
        SqliteStore::connect_with_config(&db, SqliteConfig::default())
            .await
            .unwrap(),
    );
    run_full_conformance(store).await;
}

#[tokio::test]
async fn conformance_postgres() {
    let Ok(url) = std::env::var("ORBIT_TEST_POSTGRES_URL") else {
        println!("SKIPPED conformance_postgres: ORBIT_TEST_POSTGRES_URL is not set");
        return;
    };
    let store = Arc::new(
        PostgresStore::connect(PostgresConfig::from_url(url.clone()))
            .await
            .expect("connect to postgres"),
    );

    // Full Phase 1–4 invariant conformance
    run_full_conformance(Arc::clone(&store)).await;

    // Health check reports backend == "postgres"
    let health = store.check_health(true).await;
    assert_eq!(health.backend.as_deref(), Some("postgres"));
    assert!(health.reader_pool_ok && health.writer_pool_ok);

    // LISTEN/NOTIFY wakeup round-trip
    let mut wakeups = store.subscribe_wakeups().await.unwrap();
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store.notify_wakeup("conformance_ping", Some(wf)).await;
    let payload = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wakeups.next_notification(),
    )
    .await
    .expect("wakeup timeout")
    .expect("wakeup recv");
    assert!(payload.contains("conformance_ping"));

    // Concurrent atomic budget pre-reservation race (20 parallel tasks, tight cap -> $0.00 overshoot)
    let now = OffsetDateTime::now_utc();
    let agent = test_agent(now);
    store.register_agent(&agent).await.unwrap();
    store
        .ensure_workflow(
            wf,
            &BudgetLimits {
                cost_nano_usd: Some(NanoUsd::try_from_u64(500).unwrap()),
                ..Default::default()
            },
            now,
        )
        .await
        .unwrap();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf,
            agent_id: agent.agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("pg-budget-{task_id}")).unwrap(),
            request_digest: digest("pg-budget"),
            input_json: json!({}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();

    let mut handles = Vec::new();
    for _ in 0..20 {
        let s = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            s.reserve_budget_atomic(
                wf,
                task_id,
                orbit_core::ReservationId::from_uuid(Uuid::new_v4()),
                &BudgetDelta {
                    cost_nano_usd: NanoUsd::try_from_u64(100).unwrap(),
                    ..Default::default()
                },
                now,
            )
            .await
            .is_ok()
        }));
    }
    let mut granted = 0usize;
    for h in handles {
        if h.await.unwrap() {
            granted += 1;
        }
    }
    assert_eq!(
        granted, 5,
        "exactly 5x100 should fit in 500 nano-USD cap ($0.00 overshoot)"
    );

    // 2-pool FOR UPDATE SKIP LOCKED claim race (16 concurrent claimers, 4 queued tasks -> 0 double-claims)
    let store2 = Arc::new(
        PostgresStore::connect(PostgresConfig::from_url(url))
            .await
            .unwrap(),
    );
    let mut queued_ids = Vec::new();
    for i in 0..4 {
        let tid = TaskId::from_uuid(Uuid::new_v4());
        store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf,
                agent_id: agent.agent_id,
                agent_version: "1.0.0".to_string(),
                priority: "normal".to_string(),
                idempotency_key: IdempotencyKey::new(format!("skip-lock-{i}-{tid}")).unwrap(),
                request_digest: digest(&format!("sl-{i}")),
                input_json: json!({}),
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
        queued_ids.push(tid);
    }
    let mut claim_handles = Vec::new();
    for idx in 0..16 {
        let s = if idx % 2 == 0 {
            Arc::clone(&store)
        } else {
            Arc::clone(&store2)
        };
        claim_handles.push(tokio::spawn(async move {
            s.claim_next_queued_task(&[], now)
                .await
                .unwrap()
                .map(|t| t.record.id)
        }));
    }
    let mut claimed = std::collections::HashSet::new();
    for ch in claim_handles {
        if let Some(cid) = ch.await.unwrap() {
            assert!(claimed.insert(cid), "double-claimed task {cid}!");
        }
    }
    assert!(
        claimed.len() >= 4,
        "all 4 queued tasks should be claimed without duplicates"
    );

    // 9. Durable Steering Directives: FIFO consumption, idempotent second consume, tenant scoping
    let steer_task = queued_ids[0];
    let tenant_default = orbit_core::TenantId::default();
    let d1 = store
        .enqueue_steering_directive(orbit_state::CreateSteeringDirectiveParams {
            tenant_id: tenant_default.clone(),
            task_id: steer_task,
            source: "human".to_string(),
            actor: "operator@orbit".to_string(),
            message: "First directive".to_string(),
            persistent: false,
            now,
        })
        .await
        .unwrap();
    let d2 = store
        .enqueue_steering_directive(orbit_state::CreateSteeringDirectiveParams {
            tenant_id: tenant_default.clone(),
            task_id: steer_task,
            source: "watchdog".to_string(),
            actor: "orbit-watchdog".to_string(),
            message: "Second directive".to_string(),
            persistent: false,
            now: now + time::Duration::seconds(1),
        })
        .await
        .unwrap();
    assert_eq!(d1.status, "pending");
    assert_eq!(d2.status, "pending");

    let consumed = store
        .consume_pending_steering_directives(steer_task, AttemptEpoch::new(3), now)
        .await
        .unwrap();
    assert_eq!(consumed.len(), 2);
    assert_eq!(consumed[0].message, "First directive");
    assert_eq!(consumed[1].message, "Second directive");
    assert_eq!(consumed[0].status, "consumed");
    assert_eq!(consumed[0].consumed_attempt_epoch, Some(3));

    // Second consume is idempotently empty
    let second_consume = store
        .consume_pending_steering_directives(steer_task, AttemptEpoch::new(3), now)
        .await
        .unwrap();
    assert!(second_consume.is_empty());

    // Persistent directive remains active across repeated consumes until cleared
    let p_dir = store
        .enqueue_steering_directive(orbit_state::CreateSteeringDirectiveParams {
            tenant_id: tenant_default.clone(),
            task_id: steer_task,
            source: "human".to_string(),
            actor: "operator@orbit".to_string(),
            message: "Never cite unverified sources".to_string(),
            persistent: true,
            now: now + time::Duration::seconds(2),
        })
        .await
        .unwrap();
    assert!(p_dir.persistent);
    let p_t1 = store
        .consume_pending_steering_directives(steer_task, AttemptEpoch::new(3), now)
        .await
        .unwrap();
    let p_t2 = store
        .consume_pending_steering_directives(steer_task, AttemptEpoch::new(4), now)
        .await
        .unwrap();
    assert_eq!(p_t1.len(), 1);
    assert_eq!(p_t2.len(), 1);
    assert!(p_t2[0].persistent);
    assert!(store
        .clear_persistent_steering(&tenant_default, steer_task, p_dir.directive_id, now)
        .await
        .unwrap());
    let p_t3 = store
        .consume_pending_steering_directives(steer_task, AttemptEpoch::new(4), now)
        .await
        .unwrap();
    assert!(p_t3.is_empty());
    assert!(second_consume.is_empty());

    let listed = store.list_steering_directives(steer_task).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].tenant_id, tenant_default);

    // 10. Runtime PostgreSQL Row-Level Security (`begin_tenant_tx`)
    let mut rls_tx = store.begin_tenant_tx("tenant_b").await.unwrap();
    let current_t: String =
        sqlx::query_scalar("SELECT current_setting('orbit.current_tenant', true)")
            .fetch_one(&mut *rls_tx)
            .await
            .unwrap();
    assert_eq!(current_t, "tenant_b");
    let bypass: bool = sqlx::query_scalar(
        "SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut *rls_tx)
    .await
    .unwrap_or(true);
    if !bypass {
        let leaked_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE tenant_id = 'default'")
                .fetch_one(&mut *rls_tx)
                .await
                .unwrap();
        assert_eq!(
            leaked_rows, 0,
            "RLS must hide default-tenant tasks from tenant_b"
        );
    }
    rls_tx.commit().await.unwrap();
}

#[tokio::test]
async fn sqlite_shared_state_tenant_isolation_and_atomic_tenant_event() {
    use orbit_core::EventKind;
    use orbit_state::RecordEventParams;
    let dir = std::env::temp_dir().join(format!("orbit-t1-iso-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("orbit.db");
    let store = SqliteStore::connect_with_config(&db_path, SqliteConfig::default())
        .await
        .unwrap();
    let now = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();

    let ta = orbit_core::TenantId::new("tenant_alpha").unwrap();
    let tb = orbit_core::TenantId::new("tenant_beta").unwrap();
    let caller = StateCallerContext {
        task_id: None,
        attempt_epoch: None,
        principals: vec!["operator".to_string()],
    };

    // Tenant A writes non-workflow shared_project entry
    store
        .write_shared_state(WriteStateParams {
            scope: StateScope::SharedProject,
            scope_id: "shared_ns".to_string(),
            key: "secret_cfg".to_string(),
            value: json!({ "flag": "alpha_only" }),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::RejectStale),
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: Some("alpha secret".to_string()),
            tags: Vec::new(),
            embedding: None,
            embedding_model: None,
            tenant_id: Some(ta.clone()),
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap();

    // Tenant B cannot read, list, overwrite, or delete Tenant A's non-workflow row
    assert!(store
        .read_shared_state(ReadStateParams {
            scope: StateScope::SharedProject,
            scope_id: "shared_ns".to_string(),
            key: "secret_cfg".to_string(),
            tenant_id: Some(tb.clone()),
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap()
        .is_none());
    let b_list = store
        .list_shared_state_for_tenant(&tb, Some(StateScope::SharedProject), None, now)
        .await
        .unwrap();
    assert!(b_list.is_empty());
    assert!(store
        .write_shared_state(WriteStateParams {
            scope: StateScope::SharedProject,
            scope_id: "shared_ns".to_string(),
            key: "secret_cfg".to_string(),
            value: json!({ "flag": "evil" }),
            expected_version: 1,
            conflict_policy: Some(ConflictPolicy::RejectStale),
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: Vec::new(),
            embedding: None,
            embedding_model: None,
            tenant_id: Some(tb.clone()),
            caller: caller.clone(),
            now,
        })
        .await
        .is_err());
    assert!(store
        .delete_shared_state(DeleteStateParams {
            scope: StateScope::SharedProject,
            scope_id: "shared_ns".to_string(),
            key: "secret_cfg".to_string(),
            expected_version: None,
            tenant_id: Some(tb.clone()),
            caller: caller.clone(),
            now,
        })
        .await
        .is_err());

    // Single-tx record_tenant_event preserves tenant_id accurately
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .record_tenant_event(
            &ta,
            RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: orbit_core::ExecutionMode::Live,
                kind: EventKind::TenantCreated,
                detail: json!({ "note": "alpha" }),
            },
        )
        .await
        .unwrap();
    let a_events = store.export_audit_events(&ta, None, 10).await.unwrap();
    let b_events = store.export_audit_events(&tb, None, 10).await.unwrap();
    assert_eq!(a_events.len(), 1);
    assert!(b_events.is_empty());

    // Atomic max_remediations: two concurrent RemediateReplan writes with max_remediations=1
    // must persist exactly ONE RemediateReplan and downgrade the second to Failed.
    let v_policy = orbit_core::VerificationPolicy {
        checks: vec![orbit_core::VerificationCheckSpec::RequiredKeywords {
            must_contain: vec!["must_exist".to_string()],
            must_not_contain: Vec::new(),
            case_sensitive: false,
        }],
        on_failure: orbit_core::VerificationFailureAction::TriggerReplan,
        max_remediations: 1,
    };
    let s1 = store.clone();
    let s2 = store.clone();
    let p1 = v_policy.clone();
    let p2 = v_policy.clone();
    let wf_v = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_v, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let (r1, r2) = tokio::join!(
        s1.record_verification(orbit_state::RecordVerificationParams {
            verification_id: orbit_core::VerificationId::from_uuid(Uuid::new_v4()),
            workflow_id: wf_v,
            plan_id: None,
            task_id: None,
            verdict: orbit_core::VerificationVerdict::RemediateReplan,
            policy: p1,
            outcomes: Vec::new(),
            remediation_count: 1,
            verifier_model_id: None,
            detail: "race-1".to_string(),
            created_at: now,
        }),
        s2.record_verification(orbit_state::RecordVerificationParams {
            verification_id: orbit_core::VerificationId::from_uuid(Uuid::new_v4()),
            workflow_id: wf_v,
            plan_id: None,
            task_id: None,
            verdict: orbit_core::VerificationVerdict::RemediateReplan,
            policy: p2,
            outcomes: Vec::new(),
            remediation_count: 1,
            verifier_model_id: None,
            detail: "race-2".to_string(),
            created_at: now,
        }),
    );
    let verdicts = [r1.unwrap().verdict, r2.unwrap().verdict];
    let replans = verdicts
        .iter()
        .filter(|v| **v == orbit_core::VerificationVerdict::RemediateReplan)
        .count();
    let failed = verdicts
        .iter()
        .filter(|v| **v == orbit_core::VerificationVerdict::Failed)
        .count();
    assert_eq!(
        replans, 1,
        "exactly one concurrent caller may win RemediateReplan"
    );
    assert_eq!(
        failed, 1,
        "second concurrent caller must downgrade to Failed"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn conformance_postgres_rls_nobypass() {
    let Ok(admin_url) = std::env::var("ORBIT_TEST_POSTGRES_URL") else {
        println!("SKIPPED conformance_postgres_rls_nobypass: ORBIT_TEST_POSTGRES_URL is not set");
        return;
    };

    // 1. Run migrations using admin/CI connection and idempotently create NOBYPASSRLS role.
    let admin_store = PostgresStore::connect(PostgresConfig::from_url(admin_url.clone()))
        .await
        .expect("admin connect to postgres");

    let app_pass = "orbit_rls_app_ci_pw";
    sqlx::query(
        "DO $$
         BEGIN
           IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'orbit_rls_app') THEN
             CREATE ROLE orbit_rls_app LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS PASSWORD 'orbit_rls_app_ci_pw';
           ELSE
             ALTER ROLE orbit_rls_app WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS PASSWORD 'orbit_rls_app_ci_pw';
           END IF;
         END $$;",
    )
    .execute(admin_store.pool())
    .await
    .expect("create orbit_rls_app role");
    sqlx::query("GRANT USAGE ON SCHEMA public TO orbit_rls_app")
        .execute(admin_store.pool())
        .await
        .expect("grant schema usage");
    sqlx::query(
        "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO orbit_rls_app",
    )
    .execute(admin_store.pool())
    .await
    .expect("grant table privileges");
    sqlx::query("GRANT USAGE, SELECT, UPDATE ON ALL SEQUENCES IN SCHEMA public TO orbit_rls_app")
        .execute(admin_store.pool())
        .await
        .expect("grant sequence privileges");

    // 2. Build NOBYPASSRLS DSN from ORBIT_TEST_POSTGRES_URL.
    let (scheme, rest) = admin_url
        .split_once("://")
        .expect("valid postgres url scheme");
    let (_, host_and_db) = rest
        .rsplit_once('@')
        .expect("postgres url must contain credentials");
    let rls_url = format!("{scheme}://orbit_rls_app:{app_pass}@{host_and_db}");

    let mut rls_cfg = PostgresConfig::from_url(rls_url);
    rls_cfg.run_migrations = false;
    let rls_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect(&rls_cfg.url)
        .await
        .expect("connect raw pool as orbit_rls_app");
    let rls_store = Arc::new(
        PostgresStore::connect(rls_cfg)
            .await
            .expect("connect PostgresStore as orbit_rls_app"),
    );

    let now = OffsetDateTime::now_utc();
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let tenant_a = TenantId::new(format!("rls_a_{suffix}")).unwrap();
    let tenant_b = TenantId::new(format!("rls_b_{suffix}")).unwrap();

    // 3a. Tenant A creates/reads/updates across RLS-protected tables under NOBYPASSRLS.
    for (tid, name) in [(&tenant_a, "RLS Tenant A"), (&tenant_b, "RLS Tenant B")] {
        rls_store
            .create_tenant(&orbit_core::TenantRecord {
                tenant_id: tid.clone(),
                display_name: name.to_string(),
                status: orbit_core::TenantStatus::Active,
                quota: orbit_core::TenantQuota::default(),
                created_at: now,
            })
            .await
            .expect("create tenant under NOBYPASSRLS");
    }

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let agent = AgentSpec {
        agent_id,
        version: "1.0.0".to_string(),
        name: "rls-agent".to_string(),
        runtime: "mock".to_string(),
        entrypoint: "mock.py".to_string(),
        capability_ceiling: CapabilitySet::new(),
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: now,
    };
    rls_store.register_agent(&agent).await.unwrap();
    rls_store
        .set_agent_tenant(agent_id, "1.0.0", &tenant_a)
        .await
        .unwrap();

    let wf_a = WorkflowId::from_uuid(Uuid::new_v4());
    let task_a = TaskId::from_uuid(Uuid::new_v4());
    rls_store
        .ensure_workflow(wf_a, &BudgetLimits::default(), now)
        .await
        .unwrap();
    rls_store
        .set_workflow_tenant(wf_a, &tenant_a)
        .await
        .unwrap();

    rls_store
        .submit_task(SubmitTaskParams {
            task_id: task_a,
            workflow_id: wf_a,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("rls-k-{suffix}")).unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({ "tenant": "a" }),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .expect("submit_task under NOBYPASSRLS");
    rls_store.set_task_tenant(task_a, &tenant_a).await.unwrap();
    let a_tasks = rls_store
        .list_tasks_for_tenant(&tenant_a, None, 20)
        .await
        .unwrap();
    assert_eq!(a_tasks.len(), 1);
    assert!(rls_store
        .list_tasks_for_tenant(&tenant_b, None, 20)
        .await
        .unwrap()
        .is_empty());

    // Shared state
    let caller = StateCallerContext {
        task_id: Some(task_a),
        attempt_epoch: Some(AttemptEpoch::new(0)),
        principals: vec!["rls-owner".to_string()],
    };
    rls_store
        .write_shared_state(WriteStateParams {
            scope: StateScope::SharedProject,
            scope_id: format!("rls_ns_{suffix}"),
            key: "cfg".to_string(),
            value: json!({ "secret": "alpha" }),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::RejectStale),
            acl: Some(StateAcl {
                owner: "rls-owner".to_string(),
                readers: vec!["*".to_string()],
                writers: vec!["*".to_string()],
            }),
            base_value: None,
            ttl_seconds: None,
            summary: Some("alpha config".to_string()),
            tags: Vec::new(),
            embedding: None,
            embedding_model: None,
            tenant_id: Some(tenant_a.clone()),
            caller: caller.clone(),
            now,
        })
        .await
        .expect("write_shared_state under NOBYPASSRLS");
    assert!(rls_store
        .read_shared_state(ReadStateParams {
            scope: StateScope::SharedProject,
            scope_id: format!("rls_ns_{suffix}"),
            key: "cfg".to_string(),
            tenant_id: Some(tenant_b.clone()),
            caller: caller.clone(),
            now,
        })
        .await
        .unwrap()
        .is_none());

    // Tenant events
    rls_store
        .record_tenant_event(
            &tenant_a,
            orbit_state::RecordEventParams {
                ts: now,
                workflow_id: wf_a,
                task_id: Some(task_a),
                attempt_epoch: Some(AttemptEpoch::new(0)),
                execution_mode: orbit_core::ExecutionMode::Live,
                kind: orbit_core::EventKind::TenantCreated,
                detail: json!({ "rls": true }),
            },
        )
        .await
        .expect("record_tenant_event under NOBYPASSRLS");
    let a_events = rls_store
        .export_audit_events(&tenant_a, None, 10)
        .await
        .unwrap();
    assert!(
        a_events
            .iter()
            .any(|e| e.kind == orbit_core::EventKind::TenantCreated),
        "expected TenantCreated event for tenant_a, got {a_events:?}"
    );
    assert!(rls_store
        .export_audit_events(&tenant_b, None, 10)
        .await
        .unwrap()
        .is_empty());

    // Plans
    let plan_id = orbit_core::PlanId::from_uuid(Uuid::new_v4());
    let plan = orbit_core::ExecutionPlan {
        plan_id,
        workflow_id: wf_a,
        goal: "rls check".to_string(),
        plan_version: 1,
        schema_version: 1,
        planner_model_id: "mock".to_string(),
        tasks: Vec::new(),
        failure_policy: orbit_core::DagFailurePolicy::FailFast,
        supervision_policy: orbit_core::SupervisionPolicy::default(),
        status: orbit_core::PlanStatus::Draft,
        replan_count: 0,
        rejection_reason: None,
        created_at: now,
        short_circuited_single_agent: false,
    };
    rls_store
        .save_execution_plan(orbit_state::SaveExecutionPlanParams {
            plan,
            planner_config: orbit_core::PlannerConfig::default(),
            capability_ceiling: Vec::new(),
            now,
        })
        .await
        .expect("save_execution_plan under NOBYPASSRLS");
    rls_store.set_plan_tenant(plan_id, &tenant_a).await.unwrap();
    assert_eq!(
        rls_store
            .list_execution_plans_for_tenant(&tenant_a)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(rls_store
        .list_execution_plans_for_tenant(&tenant_b)
        .await
        .unwrap()
        .is_empty());

    // API keys
    let key_id = Uuid::new_v4();
    rls_store
        .create_api_key(orbit_state::CreateApiKeyParams {
            key_id,
            tenant_id: tenant_a.clone(),
            name: "rls-key".to_string(),
            project_id: None,
            key_prefix: "orb_ws_rls".to_string(),
            key_suffix: Some("1234".to_string()),
            key_hash_sha256: format!("hash_rls_{suffix}"),
            encrypted_secret_blob: None,
            roles: vec![orbit_core::Role::Operator],
            expires_at: None,
            created_at: now,
        })
        .await
        .expect("create_api_key under NOBYPASSRLS");
    assert_eq!(rls_store.list_api_keys(&tenant_a).await.unwrap().len(), 1);
    assert!(rls_store.list_api_keys(&tenant_b).await.unwrap().is_empty());

    // Provider keys & credit accounts
    rls_store
        .upsert_tenant_provider_key(&tenant_a, "openai", "sk-...rls", "nonce", "cipher", 1, now)
        .await
        .expect("upsert_tenant_provider_key under NOBYPASSRLS");
    assert_eq!(
        rls_store
            .list_tenant_provider_keys(&tenant_a)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(rls_store
        .list_tenant_provider_keys(&tenant_b)
        .await
        .unwrap()
        .is_empty());

    let acct_a = rls_store
        .get_or_create_credit_account(&tenant_a, true, now)
        .await
        .expect("get_or_create_credit_account under NOBYPASSRLS");
    assert_eq!(acct_a.tenant_id, tenant_a);

    // Webhook deliveries
    rls_store
        .record_payment_webhook_delivery(&orbit_core::PaymentWebhookDelivery {
            delivery_id: format!("wh_rls_{suffix}"),
            provider: orbit_core::PaymentProvider::Dodo,
            event_type: "payment.succeeded".to_string(),
            external_payment_id: format!("pay_rls_{suffix}"),
            external_ref: format!("dodo:rls_{suffix}"),
            tenant_id: Some(tenant_a.to_string()),
            currency: "USD".to_string(),
            amount_minor_units: 1000,
            computed_nano_usd: 10_000_000_000,
            signature_verified: true,
            status: orbit_core::WebhookDeliveryStatus::Credited,
            error_message: None,
            payload_sanitized_json: json!({ "ok": true }),
            replay_count: 0,
            last_replayed_at: None,
            created_at: now,
        })
        .await
        .expect("record_payment_webhook_delivery under NOBYPASSRLS");

    // 3b. Direct raw query as orbit_rls_app WITHOUT orbit.current_tenant / orbit.bypass_rls MUST return 0 rows!
    for (table, sql) in [
        ("tasks", "SELECT COUNT(*) FROM tasks"),
        ("shared_state", "SELECT COUNT(*) FROM shared_state"),
        ("api_keys", "SELECT COUNT(*) FROM api_keys"),
        (
            "payment_webhook_deliveries",
            "SELECT COUNT(*) FROM payment_webhook_deliveries",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(&rls_pool)
            .await
            .unwrap_or_else(|e| panic!("raw count on {table} failed: {e}"));
        assert_eq!(
            count, 0,
            "FORCE ROW LEVEL SECURITY leak: raw query on {table} returned {count} rows without tenant/bypass context"
        );
    }

    // 3c. Tenant B context cannot read or mutate Tenant A's rows.
    let mut tb_tx = rls_pool.begin().await.unwrap();
    sqlx::query("SELECT set_config('orbit.current_tenant', $1, true)")
        .bind(tenant_b.as_str())
        .execute(&mut *tb_tx)
        .await
        .unwrap();
    for (table, sql) in [
        ("tasks", "SELECT COUNT(*) FROM tasks"),
        ("shared_state", "SELECT COUNT(*) FROM shared_state"),
        ("api_keys", "SELECT COUNT(*) FROM api_keys"),
        (
            "payment_webhook_deliveries",
            "SELECT COUNT(*) FROM payment_webhook_deliveries",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(&mut *tb_tx)
            .await
            .unwrap();
        assert_eq!(count, 0, "tenant_b leaked rows from {table}");
    }
    let mutated = sqlx::query("UPDATE tasks SET status = 'cancelled' WHERE task_id = $1")
        .bind(task_a.as_uuid().to_string())
        .execute(&mut *tb_tx)
        .await
        .unwrap();
    assert_eq!(
        mutated.rows_affected(),
        0,
        "tenant_b must not mutate tenant_a task"
    );
    tb_tx.commit().await.unwrap();
}

#[tokio::test]
async fn p21_value_provenance_roundtrip_and_tenant_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("prov.db");
    let store = SqliteStore::connect_with_config(&db, SqliteConfig::default())
        .await
        .unwrap();
    let tenant_a = orbit_core::TenantId::new("tenant-a").unwrap();
    let tenant_b = orbit_core::TenantId::new("tenant-b").unwrap();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let record = orbit_core::ValueProvenance {
        value_ref: "orbit://artifact/deadbeef".to_string(),
        origin: orbit_core::ProvenanceOrigin::ToolOutput {
            tool_name: "fetch_web".to_string(),
            server_id: None,
        },
        taint: TaintState::Tainted {
            sources: vec!["fetch_web".to_string()],
        },
        allowed_readers: None,
        sink_policy: orbit_core::SinkPolicy::ReadOnlyOnly,
        declassified_for_sinks: Vec::new(),
    };

    store
        .upsert_value_provenance(&tenant_a, task_id, &record)
        .await
        .unwrap();

    let rows_a = store
        .list_value_provenance_for_task(&tenant_a, task_id)
        .await
        .unwrap();
    assert_eq!(rows_a.len(), 1);
    assert_eq!(rows_a[0].value_ref, "orbit://artifact/deadbeef");

    let rows_b = store
        .list_value_provenance_for_task(&tenant_b, task_id)
        .await
        .unwrap();
    assert!(
        rows_b.is_empty(),
        "tenant_b must not see tenant_a provenance"
    );

    assert!(!store
        .declassify_value_provenance(&tenant_b, task_id, "orbit://artifact/deadbeef", "http_post")
        .await
        .unwrap());
    assert!(store
        .declassify_value_provenance(&tenant_a, task_id, "orbit://artifact/deadbeef", "http_post")
        .await
        .unwrap());
    let after = store
        .list_value_provenance_for_task(&tenant_a, task_id)
        .await
        .unwrap();
    assert_eq!(
        after[0].declassified_for_sinks,
        vec!["http_post".to_string()]
    );
}

async fn test_receipts_keys_and_action_outcomes<S: StateStore + 'static>(store: Arc<S>) {
    let now = OffsetDateTime::now_utc();
    let tenant = orbit_core::TenantId::new("receipt-tenant").unwrap();
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let receipt_id = orbit_core::ReceiptId::from_uuid(Uuid::new_v4());
    let digest = |s: &str| ContentDigest::new(orbit_core::sha256_hex(s.as_bytes())).unwrap();

    // 1. Key lifecycle upsert & list
    let mut key = orbit_core::SigningKeyRecord {
        kid: format!("rk-conf-{}", Uuid::new_v4().simple()),
        public_key_hex: digest("pk-1").as_str().to_string(),
        signer_trust_tier: orbit_core::SignerTrustTier::IsolatedProcess,
        status: orbit_core::SigningKeyStatus::Active,
        created_at: now,
        rotated_at: None,
        revoked_at: None,
        revocation_reason: None,
    };
    store
        .upsert_receipt_signing_key(&tenant, &key)
        .await
        .unwrap();
    let fetched = store
        .get_receipt_signing_key(&tenant, &key.kid)
        .await
        .unwrap()
        .expect("key must exist");
    assert_eq!(fetched.status, orbit_core::SigningKeyStatus::Active);

    key.status = orbit_core::SigningKeyStatus::VerifyOnly;
    key.rotated_at = Some(now);
    store
        .upsert_receipt_signing_key(&tenant, &key)
        .await
        .unwrap();
    let keys = store.list_receipt_signing_keys(&tenant).await.unwrap();
    assert!(keys
        .iter()
        .any(|k| k.kid == key.kid && k.status == orbit_core::SigningKeyStatus::VerifyOnly));

    // 2. Save receipt + clean action outcome evidence atomically
    let unsigned = orbit_core::RunReceiptUnsignedInput {
        receipt_id,
        worker: orbit_core::WorkerIdentityBinding {
            tenant_id: tenant.clone(),
            project_id: Some("proj-r".to_string()),
            workflow_id: Some(wf_id),
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            worker_id: "worker-conf-1".to_string(),
            worker_pool_id: None,
            worker_attestation_sha256: digest("att-1"),
            sandbox_enforcement_tier: orbit_core::SandboxEnforcementTier::OsEnforcedOci,
        },
        workspace_proof: None,
        tool_calls: vec![],
        verifier_verdicts: vec![serde_json::json!({"verdict": "pass"})],
        effect_counts: std::collections::BTreeMap::new(),
        action_outcomes: vec![orbit_core::ActionOutcomeRecord {
            action_class: "workspace.commit".to_string(),
            reversibility_class: orbit_core::EffectReversibilityClass::LocalWorkspace,
            verification_status: "passed".to_string(),
            conflict_status: "clean".to_string(),
            human_override: None,
        }],
        pre_redaction_payload_sha256: digest("pre-redact"),
        redacted: false,
        started_at: now,
        completed_at: now,
    };
    let payload = unsigned.into_payload(
        key.kid.clone(),
        orbit_core::SignerTrustTier::IsolatedProcess,
        1,
        now,
    );
    let envelope =
        orbit_core::wrap_signed_receipt(key.kid.clone(), &payload, "0".repeat(128)).unwrap();
    store
        .save_run_receipt_atomic(orbit_state::SaveRunReceiptParams {
            tenant_id: tenant.clone(),
            workflow_id: wf_id,
            execution_mode: orbit_core::ExecutionMode::Live,
            envelope,
            payload,
            now,
        })
        .await
        .unwrap();

    let got = store
        .get_run_receipt(&tenant, receipt_id)
        .await
        .unwrap()
        .expect("receipt must exist");
    assert_eq!(got.signer_kid, key.kid);
    assert_eq!(
        store
            .list_run_receipts_for_task(&tenant, task_id)
            .await
            .unwrap()
            .len(),
        1
    );
    let ev = store
        .list_action_outcome_evidence(&tenant, Some("workspace.commit"), 50)
        .await
        .unwrap();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].verification_status, "passed");
}

async fn test_scoped_recovery_lineage_and_compensators<S: StateStore + 'static>(store: Arc<S>) {
    let now = OffsetDateTime::now_utc();
    let tenant = orbit_core::TenantId::new("recovery-tenant").unwrap();
    let ws_id = orbit_core::WorkspaceId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_a = TaskId::from_uuid(Uuid::new_v4());
    let digest = |s: &str| ContentDigest::new(orbit_core::sha256_hex(s.as_bytes())).unwrap();

    // Register compensator contract
    let comp = orbit_core::RegisteredCompensatorContract {
        tool_id: "create_branch".into(),
        compensator_tool_id: "delete_branch".into(),
        arg_mapping_json: serde_json::json!({"branch": "feat-1"}),
        reversibility_class: orbit_core::EffectReversibilityClass::CompensatableSaga,
    };
    store
        .upsert_saga_compensator(&tenant, &comp, now)
        .await
        .unwrap();
    assert_eq!(
        store
            .get_saga_compensator(&tenant, "create_branch")
            .await
            .unwrap()
            .unwrap()
            .compensator_tool_id,
        "delete_branch"
    );
    assert_eq!(
        store.list_saga_compensators(&tenant).await.unwrap().len(),
        1
    );

    // Record file delta lineage
    let deltas = vec![orbit_core::WorkspaceCommitFileDelta {
        commit_id: Uuid::new_v4().to_string(),
        task_id: task_a,
        rel_path: "src/a.rs".into(),
        pre_version: 0,
        pre_sha256: None,
        pre_artifact_ref: None,
        post_version: 1,
        post_sha256: Some(digest("a-v1")),
        op_kind: "upsert".into(),
    }];
    store
        .record_workspace_commit_files(&tenant, ws_id, &deltas, now)
        .await
        .unwrap();
    assert_eq!(
        store
            .list_workspace_commit_files_for_task(&tenant, ws_id, task_a)
            .await
            .unwrap()
            .len(),
        1
    );

    // Apply atomic revert & verify audit row
    let rec = store
        .apply_workspace_revert_atomic(orbit_state::ApplyWorkspaceRevertParams {
            recovery_id: orbit_core::RecoveryId::from_uuid(Uuid::new_v4()),
            tenant_id: tenant.clone(),
            workspace_id: ws_id,
            target_task_id: task_a,
            workflow_id: wf_id,
            recovery_scope: orbit_core::RecoveryScope::Full,
            status: orbit_core::RecoveryPlanStatus::Ready,
            file_actions: vec![orbit_core::FileRevertAction::DeleteCreatedFile {
                rel_path: "src/a.rs".into(),
                from_version: 0,
                from_sha256: Some(digest("a-v1")),
            }],
            skipped_conflicts: vec![],
            compensated_sagas: vec![],
            untouched_irreversible: vec![],
            actor: "operator".into(),
            now,
        })
        .await
        .unwrap();
    assert_eq!(rec.status, "ready");
    assert_eq!(
        store
            .list_recovery_executions(&tenant, Some(ws_id), 20)
            .await
            .unwrap()
            .len(),
        1
    );
}

async fn test_worker_cards_conformance<S: StateStore + 'static>(store: Arc<S>) {
    let now = OffsetDateTime::now_utc();
    let tenant_a = orbit_core::TenantId::new("wc-tenant-a").unwrap();
    let tenant_b = orbit_core::TenantId::new("wc-tenant-b").unwrap();

    let mut manifest = orbit_core::WorkerCardManifest {
        schema_version: orbit_core::WORKER_CARD_SCHEMA_VERSION.to_string(),
        slug: "conformance-fixer".to_string(),
        display_name: "Conformance Fixer".to_string(),
        harness_kind: "coding_agent".to_string(),
        model_pin: "anthropic/claude-sonnet-4".to_string(),
        max_budget_nano_usd: orbit_core::NanoUsd::new(100_000_000).unwrap(),
        max_steps: 10,
        sandbox_enforcement_policy: orbit_core::WorkspaceEnforcementPolicy::AllowDevFallback,
        workspace_mounts: vec![orbit_core::WorkspaceMountSpec {
            workspace_id: None,
            path_globs: vec!["src/*".to_string()],
            access: orbit_core::MountAccess::ReadWrite,
        }],
        memory_mounts: vec![],
        tool_scopes: vec![],
        pinned_mcp_tools: vec![],
        action_risk_map: std::collections::BTreeMap::new(),
        schedule_eligible: false,
        required_checks: vec![],
        verifier_policy_hash: digest("verifier-v1"),
    };
    let compiled_v1 = orbit_core::compile_worker_card(&manifest).unwrap();
    let card_v1_id = orbit_core::WorkerCardId::from_uuid(Uuid::new_v4());
    let (card_v1, created) = store
        .register_worker_card_atomic(orbit_state::RegisterWorkerCardParams {
            card_id: card_v1_id,
            tenant_id: tenant_a.clone(),
            manifest: manifest.clone(),
            compiled_policy: compiled_v1.clone(),
            created_by: "op".into(),
            now,
        })
        .await
        .unwrap();
    assert!(created);
    assert_eq!(card_v1.version_seq, 1);
    for risk in orbit_core::ActionRiskClass::ALL {
        assert_eq!(
            card_v1.trust_states.get(&risk).copied(),
            Some(orbit_core::TrustTier::Manual)
        );
    }

    // Re-registering same digest is idempotent
    let (dup, created_dup) = store
        .register_worker_card_atomic(orbit_state::RegisterWorkerCardParams {
            card_id: orbit_core::WorkerCardId::from_uuid(Uuid::new_v4()),
            tenant_id: tenant_a.clone(),
            manifest: manifest.clone(),
            compiled_policy: compiled_v1.clone(),
            created_by: "op".into(),
            now,
        })
        .await
        .unwrap();
    assert!(!created_dup);
    assert_eq!(dup.card_id, card_v1.card_id);

    // Tenant B cannot see Tenant A's card
    assert!(store
        .get_worker_card_by_id(&tenant_b, card_v1.card_id)
        .await
        .unwrap()
        .is_none());

    // Mutating model_pin creates version 2 with fresh digest initialized strictly at Manual
    manifest.model_pin = "openai/gpt-5".to_string();
    let compiled_v2 = orbit_core::compile_worker_card(&manifest).unwrap();
    assert_ne!(compiled_v2.card_digest, compiled_v1.card_digest);
    let (card_v2, created_v2) = store
        .register_worker_card_atomic(orbit_state::RegisterWorkerCardParams {
            card_id: orbit_core::WorkerCardId::from_uuid(Uuid::new_v4()),
            tenant_id: tenant_a.clone(),
            manifest: manifest.clone(),
            compiled_policy: compiled_v2,
            created_by: "op".into(),
            now,
        })
        .await
        .unwrap();
    assert!(created_v2);
    assert_eq!(card_v2.version_seq, 2);
    assert_eq!(
        store
            .get_latest_worker_card_by_slug(&tenant_a, "conformance-fixer")
            .await
            .unwrap()
            .unwrap()
            .card_id,
        card_v2.card_id
    );
    for risk in orbit_core::ActionRiskClass::ALL {
        assert_eq!(
            card_v2.trust_states.get(&risk).copied(),
            Some(orbit_core::TrustTier::Manual)
        );
    }

    // Revoking v1 marks status=revoked and all trust states quarantined
    let revoked = store
        .revoke_worker_card_atomic(&tenant_a, card_v1.card_id, "compromised model", now)
        .await
        .unwrap();
    assert_eq!(revoked.status, orbit_core::WorkerCardStatus::Revoked);
    for risk in orbit_core::ActionRiskClass::ALL {
        assert_eq!(
            revoked.trust_states.get(&risk).copied(),
            Some(orbit_core::TrustTier::Quarantined)
        );
    }
}

async fn test_gatekeeper_tokens_conformance<S: StateStore + 'static>(store: Arc<S>) {
    let now = OffsetDateTime::now_utc();
    let tenant = orbit_core::TenantId::new("gk-tenant").unwrap();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let epoch = AttemptEpoch::new(1);
    let card_digest = digest("gk-card-v1");
    let target_digest = digest("gk-target-v1");

    // 1. Record verifier attestation
    let att_id = orbit_core::AttestationId::from_uuid(Uuid::new_v4());
    let stored_att = store
        .record_verifier_attestation_atomic(orbit_state::RecordVerifierAttestationParams {
            attestation: orbit_core::VerifierAttestation {
                attestation_id: att_id,
                tenant_id: tenant.clone(),
                task_id,
                attempt_epoch: epoch,
                receipt_id: orbit_core::ReceiptId::from_uuid(Uuid::new_v4()),
                card_digest: card_digest.clone(),
                worker_model_pin: "anthropic/claude-sonnet-4".to_string(),
                verifier_model_family: "openai".to_string(),
                verdict: orbit_core::VerifierDecision::Pass,
                evidence_sha256: digest("gk-ev"),
                rationale_codes: vec!["ok".to_string()],
                created_at: now,
            },
            evidence_summary: serde_json::json!({"ok": true}),
            created_by: "verifier".to_string(),
        })
        .await
        .unwrap();
    assert_eq!(stored_att.attestation.attestation_id, att_id);
    assert!(store
        .get_latest_verifier_attestation_for_task(&tenant, task_id)
        .await
        .unwrap()
        .is_some());

    // 2. Issue token (hash only)
    let tok_id = orbit_core::ReleaseTokenId::from_uuid(Uuid::new_v4());
    let tok_hash = orbit_core::sha256_hex(b"orb_rel_test_secret_1");
    store
        .issue_gatekeeper_release_token_atomic(orbit_state::IssueGatekeeperTokenParams {
            release_token_id: tok_id,
            tenant_id: tenant.clone(),
            task_id,
            attempt_epoch: epoch,
            card_digest: card_digest.clone(),
            tool_id: "deploy.prod".to_string(),
            action_class: "external_write".to_string(),
            target_digest: target_digest.clone(),
            action_risk_class: orbit_core::ActionRiskClass::IrreversibleNarrow,
            token_hmac_sha256: tok_hash.clone(),
            approved_via: "human_approval".to_string(),
            approved_by: Some("op".to_string()),
            receipt_id: None,
            attestation_id: Some(att_id),
            issued_at: now,
            expires_at: now + time::Duration::seconds(300),
        })
        .await
        .unwrap();

    // 3. Scope mismatch rejected
    let mm = store
        .consume_gatekeeper_release_token_atomic(orbit_state::ConsumeGatekeeperTokenParams {
            tenant_id: tenant.clone(),
            token_hmac_sha256: tok_hash.clone(),
            task_id,
            attempt_epoch: epoch,
            card_digest: card_digest.clone(),
            tool_id: "deploy.other".to_string(),
            target_digest: target_digest.clone(),
            effect_id: None,
            now,
        })
        .await;
    assert!(matches!(
        mm,
        Err(orbit_state::StateError::Core(
            orbit_core::CoreError::ReleaseTokenScopeMismatch { .. }
        ))
    ));

    // 4. First valid consume succeeds
    let consumed = store
        .consume_gatekeeper_release_token_atomic(orbit_state::ConsumeGatekeeperTokenParams {
            tenant_id: tenant.clone(),
            token_hmac_sha256: tok_hash.clone(),
            task_id,
            attempt_epoch: epoch,
            card_digest: card_digest.clone(),
            tool_id: "deploy.prod".to_string(),
            target_digest: target_digest.clone(),
            effect_id: None,
            now,
        })
        .await
        .unwrap();
    assert!(consumed.consumed_at.is_some());

    // 5. Second consume rejected with RELEASE_TOKEN_ALREADY_CONSUMED
    let replay = store
        .consume_gatekeeper_release_token_atomic(orbit_state::ConsumeGatekeeperTokenParams {
            tenant_id: tenant.clone(),
            token_hmac_sha256: tok_hash,
            task_id,
            attempt_epoch: epoch,
            card_digest: card_digest.clone(),
            tool_id: "deploy.prod".to_string(),
            target_digest: target_digest.clone(),
            effect_id: None,
            now,
        })
        .await;
    assert!(matches!(
        replay,
        Err(orbit_state::StateError::Core(
            orbit_core::CoreError::ReleaseTokenAlreadyConsumed
        ))
    ));

    // 6. Expired token rejected
    let exp_hash = orbit_core::sha256_hex(b"orb_rel_test_secret_expired");
    store
        .issue_gatekeeper_release_token_atomic(orbit_state::IssueGatekeeperTokenParams {
            release_token_id: orbit_core::ReleaseTokenId::from_uuid(Uuid::new_v4()),
            tenant_id: tenant.clone(),
            task_id,
            attempt_epoch: epoch,
            card_digest: card_digest.clone(),
            tool_id: "deploy.prod".to_string(),
            action_class: "external_write".to_string(),
            target_digest: target_digest.clone(),
            action_risk_class: orbit_core::ActionRiskClass::IrreversibleNarrow,
            token_hmac_sha256: exp_hash.clone(),
            approved_via: "human_approval".to_string(),
            approved_by: Some("op".to_string()),
            receipt_id: None,
            attestation_id: None,
            issued_at: now - time::Duration::seconds(60),
            expires_at: now - time::Duration::seconds(1),
        })
        .await
        .unwrap();
    let exp = store
        .consume_gatekeeper_release_token_atomic(orbit_state::ConsumeGatekeeperTokenParams {
            tenant_id: tenant,
            token_hmac_sha256: exp_hash,
            task_id,
            attempt_epoch: epoch,
            card_digest,
            tool_id: "deploy.prod".to_string(),
            target_digest,
            effect_id: None,
            now,
        })
        .await;
    assert!(matches!(
        exp,
        Err(orbit_state::StateError::Core(
            orbit_core::CoreError::ReleaseTokenExpired
        ))
    ));
}

async fn test_earned_autonomy_conformance<S: StateStore + 'static>(store: Arc<S>) {
    let now = OffsetDateTime::now_utc();
    let tenant = orbit_core::TenantId::new("ea-tenant").unwrap();
    let manifest = orbit_core::WorkerCardManifest {
        schema_version: orbit_core::WORKER_CARD_SCHEMA_VERSION.to_string(),
        slug: "ea-card".to_string(),
        display_name: "EA Card".to_string(),
        harness_kind: "coding_agent".to_string(),
        model_pin: "anthropic/claude-sonnet-4".to_string(),
        max_budget_nano_usd: orbit_core::NanoUsd::new(100_000_000).unwrap(),
        max_steps: 10,
        sandbox_enforcement_policy: orbit_core::WorkspaceEnforcementPolicy::AllowDevFallback,
        workspace_mounts: vec![],
        memory_mounts: vec![],
        tool_scopes: vec![],
        pinned_mcp_tools: vec![],
        action_risk_map: std::collections::BTreeMap::new(),
        schedule_eligible: false,
        required_checks: vec![],
        verifier_policy_hash: digest("ea-v1"),
    };
    let compiled = orbit_core::compile_worker_card(&manifest).unwrap();
    let card_id = orbit_core::WorkerCardId::from_uuid(Uuid::new_v4());
    let (card, _) = store
        .register_worker_card_atomic(orbit_state::RegisterWorkerCardParams {
            card_id,
            tenant_id: tenant.clone(),
            manifest,
            compiled_policy: compiled,
            created_by: "op".to_string(),
            now,
        })
        .await
        .unwrap();

    // 1. Promotion request -> approve atomically updates trust tier + audit log
    let req_id = orbit_core::PromotionRequestId::from_uuid(Uuid::new_v4());
    store
        .create_trust_promotion_request_atomic(orbit_state::CreateTrustPromotionParams {
            request_id: req_id,
            tenant_id: tenant.clone(),
            card_id,
            card_digest: card.card_digest.clone(),
            action_risk_class: orbit_core::ActionRiskClass::ReversibleNarrow,
            from_tier: orbit_core::TrustTier::Manual,
            to_tier: orbit_core::TrustTier::Assisted,
            stage: "stage_a_baseline".to_string(),
            eligibility_snapshot: serde_json::json!({"eligible": true}),
            requested_by: "op".to_string(),
            now,
        })
        .await
        .unwrap();
    let decided = store
        .decide_trust_promotion_atomic(&tenant, req_id, true, "admin", "approved", now)
        .await
        .unwrap();
    assert_eq!(decided.status, "approved");

    // 2. Auto-demotion resets evidence window and logs audit entry
    let dem = store
        .apply_trust_demotion_atomic(orbit_state::ApplyTrustDemotionParams {
            tenant_id: tenant.clone(),
            card_digest: card.card_digest.clone(),
            action_risk_class: orbit_core::ActionRiskClass::ReversibleNarrow,
            from_tier: orbit_core::TrustTier::Assisted,
            to_tier: orbit_core::TrustTier::Quarantined,
            trigger_kind: "zero_tolerance_fault".to_string(),
            actor: "kernel".to_string(),
            reason: "tamper".to_string(),
            now,
        })
        .await
        .unwrap();
    assert!(dem.evidence_window_reset_at.is_some());
    assert!(store
        .get_worker_card_trust_window_reset(
            &tenant,
            &card.card_digest,
            orbit_core::ActionRiskClass::ReversibleNarrow
        )
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        store
            .list_trust_tier_audit_log(&tenant, &card.card_digest, 20)
            .await
            .unwrap()
            .len(),
        2
    );

    // 3. Schedule create + advance
    let sid = orbit_core::ScheduleId::from_uuid(Uuid::new_v4());
    let created = store
        .create_worker_card_schedule_atomic(orbit_state::CreateCardScheduleParams {
            schedule_id: sid,
            tenant_id: tenant.clone(),
            card_id,
            pinned_card_digest: card.card_digest.clone(),
            action_risk_class: orbit_core::ActionRiskClass::ReversibleNarrow,
            interval_seconds: 60,
            input_json: serde_json::json!({"job": "nightly"}),
            audit_probe_bps: 1000,
            created_by: "op".to_string(),
            now,
        })
        .await
        .unwrap();
    assert_eq!(created.run_seq, 0);
    let adv = store
        .advance_worker_card_schedule_atomic(&tenant, sid, now)
        .await
        .unwrap();
    assert_eq!(adv.run_seq, 1);
}
