//! E2E verification for Phase 3 Step 3.4:
//! - Direct typed mailboxes, schema validation, > 8 KiB artifact offloading, idempotency, ack
//! - Pub-sub topic fan-out to 3 mailboxes + DLQ on `max_deliveries` and TTL expiration
//! - Per-mailbox sliding-window rate limiting (`429 MAILBOX_RATE_LIMITED`)
//! - Dynamic taint propagation across mailbox reads (`TaskTainted` -> `TAINT_POLICY_BLOCKED`)
//! - Workflow subtree supervision (`RestartSubtree`, `IsolateFailedBranch`, `FailWorkflow`)
//!   and `INV-05` safety pause on `in_flight` / `outcome_unknown` side effects

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{
    AgentId, BudgetLimits, Capability, CapabilityGrant, ContentDigest, EffectStatus, EventKind,
    GrantId, IdempotencyKey, MessageStatus, StepKey, SupervisionPolicy, TaintState, TaskId,
    TaskState, TaskTransitionTrigger, ToolKind, ToolReplayPolicy, ToolSideEffectClass,
    ToolTrustLevel, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{ToolGateway, ToolGatewayConfig};
use orbit_protocol::{
    ApiErrorResponse, CapabilityGrantDto, DagFailurePolicy, DagNodeSpec, ExecutionEventsResponse,
    InvokeToolRequest, ListEffectsResponse, MailboxMessageResponse, NackMessageRequest,
    PublishTopicRequest, PublishTopicResponse, ReceiveMailboxRequest, ReceiveMailboxResponse,
    RegisterAgentRequest, RegisterToolRequest, SendMailboxMessageRequest,
    SetSupervisionPolicyRequest, SubmitDagRequest, SubmitDagResponse, SubmitTaskRequest,
    SubscribeTopicRequest, TaskPriority, TaskResponse, ToolResponse, TopicSubscriptionDto,
    WorkflowSummaryResponse,
};
use orbit_state::{LocalArtifactStore, SqliteStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn find_mock_worker_bin() -> PathBuf {
    let name = if cfg!(windows) {
        "orbit_mock_worker.exe"
    } else {
        "orbit_mock_worker"
    };
    let cur = std::env::current_exe().unwrap();
    for ancestor in cur.ancestors() {
        let candidate = ancestor.join(name);
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
        .join(name)
}

type HttpClient = Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>;

async fn http_raw<Req: serde::Serialize>(
    client: &HttpClient,
    method: Method,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&Req>,
) -> (StatusCode, Bytes) {
    let mut builder = Request::builder().method(method).uri(url);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let payload = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(serde_json::to_vec(b).unwrap()))
    } else {
        Full::new(Bytes::new())
    };
    let resp = client
        .request(builder.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, bytes)
}

async fn http_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    client: &HttpClient,
    method: Method,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&Req>,
) -> (StatusCode, Resp) {
    let (status, bytes) = http_raw(client, method, url, headers, body).await;
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "valid JSON response (status={status}): {e}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

fn digest_of(ch: char) -> ContentDigest {
    ContentDigest::new(std::iter::repeat_n(ch, 64).collect::<String>()).unwrap()
}

async fn spawn_test_server(
    with_supervisor: bool,
) -> (
    TempDir,
    Arc<dyn orbit_state::StateStore>,
    HttpClient,
    String,
    CancellationToken,
    tokio::task::JoinHandle<()>,
    Option<tokio::task::JoinHandle<()>>,
) {
    let dir = TempDir::new().unwrap();
    let sqlite_store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let store: Arc<dyn orbit_state::StateStore> =
        Arc::clone(&sqlite_store) as Arc<dyn orbit_state::StateStore>;
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let vault = Arc::new(orbit_gateway::SecretVault::new());
    let tool_gateway = Arc::new(
        ToolGateway::new(
            Arc::clone(&store),
            Arc::clone(&artifacts),
            vault,
            ToolGatewayConfig::default(),
        )
        .unwrap(),
    );

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(find_mock_worker_bin(), ipc_addr);
    cfg.tick_interval = Duration::from_millis(25);
    cfg.scheduler.max_global_concurrency = 4;
    cfg.scheduler.max_per_agent_concurrency = 4;

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let sup_handle = supervisor.handle();
    let shutdown = CancellationToken::new();

    let sup_task = if with_supervisor {
        let sup_shut = shutdown.clone();
        Some(tokio::spawn(async move {
            supervisor.run(sup_shut).await.unwrap();
        }))
    } else {
        None
    };

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup_handle,
        gateway: None,
        tool_gateway: Some(tool_gateway),
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: orbit_api::AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_shut = shutdown.clone();
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                srv_shut.cancelled().await;
            })
            .await
            .unwrap();
    });

    let client = Client::builder(TokioExecutor::new()).build_http();
    (
        dir,
        store,
        client,
        format!("http://{addr}"),
        shutdown,
        srv_task,
        sup_task,
    )
}

async fn make_running_task(
    store: &dyn orbit_state::StateStore,
    wf_id: WorkflowId,
    agent_id: AgentId,
    exp: OffsetDateTime,
    extra_caps: Vec<Capability>,
) -> TaskId {
    let now = OffsetDateTime::now_utc();
    let mut caps = orbit_core::CapabilitySet::new();
    for cap in extra_caps {
        caps.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: cap,
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    }
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("t-{task_id}")).unwrap(),
            request_digest: digest_of('1'),
            input_json: serde_json::json!({}),
            requested_caps: caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    task_id
}

async fn register_mock_agent(client: &HttpClient, base: &str, exp: OffsetDateTime) -> AgentId {
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let req = RegisterAgentRequest {
        agent_id,
        version: "1.0.0".into(),
        name: "mock-supervision-agent".into(),
        runtime: "mock".into(),
        entrypoint: "orbit_mock_worker".into(),
        capability_ceiling: vec![
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny).unwrap(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::mcp_tool("mcp", "slack-post", WildcardPolicy::Deny)
                    .unwrap(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
        ],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: String::new(),
        skills: Vec::new(),
        input_schema: None,
        output_schema: None,
    };
    let (status, _) = http_raw(
        client,
        Method::POST,
        &format!("{base}/v1/agents"),
        &[],
        Some(&req),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    agent_id
}

async fn wait_task_terminal_or_paused(
    client: &HttpClient,
    base: &str,
    task_id: TaskId,
    timeout: Duration,
) -> TaskResponse {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let (st, resp): (StatusCode, TaskResponse) = http_json(
            client,
            Method::GET,
            &format!("{base}/v1/tasks/{task_id}"),
            &[],
            Option::<&()>::None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if matches!(
            resp.state,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled | TaskState::Paused
        ) {
            return resp;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for task {task_id}, current state={:?}",
            resp.state
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn mailbox_send_schema_offload_idempotency_and_ack() {
    let (_dir, store, client, base, shutdown, srv, _sup) = spawn_test_server(false).await;
    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let agent_id = register_mock_agent(&client, &base, exp).await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let sender = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let receiver = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let sender_hdr = sender.to_string();
    let recv_hdr = receiver.to_string();
    let sender_headers = [
        ("X-Orbit-Task-Id", sender_hdr.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];
    let recv_headers = [
        ("X-Orbit-Task-Id", recv_hdr.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];

    let schema = serde_json::json!({
        "type": "object",
        "required": ["summary", "blob"]
    });

    // 1. Invalid schema payload -> 400 MESSAGE_SCHEMA_INVALID
    let bad_req = SendMailboxMessageRequest {
        recipient_mailbox: "planner-inbox".into(),
        message_type: "research.finding".into(),
        schema_version: 1,
        payload: serde_json::json!({"summary": "missing blob"}),
        payload_schema: Some(schema.clone()),
        idempotency_key: Some(IdempotencyKey::new("bad-1").unwrap()),
        max_deliveries: Some(3),
        ttl_seconds: Some(300),
    };
    let (status, err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/send"),
        &sender_headers,
        Some(&bad_req),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(err.code, "MESSAGE_SCHEMA_INVALID");

    // 2. Large (> 8 KiB) payload offloaded to Artifact Store + idempotent resend
    let big_blob = "X".repeat(9500);
    let ok_req = SendMailboxMessageRequest {
        recipient_mailbox: "planner-inbox".into(),
        message_type: "research.finding".into(),
        schema_version: 1,
        payload: serde_json::json!({"summary": "complete", "blob": big_blob}),
        payload_schema: Some(schema),
        idempotency_key: Some(IdempotencyKey::new("msg-large-1").unwrap()),
        max_deliveries: Some(3),
        ttl_seconds: Some(300),
    };
    let (status, first): (StatusCode, MailboxMessageResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/send"),
        &sender_headers,
        Some(&ok_req),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(first.status, MessageStatus::Pending);
    assert!(first.offloaded);
    assert_eq!(first.payload["blob"].as_str().unwrap().len(), 9500);

    // Same idempotency key + identical payload -> idempotent duplicate
    let (status, dup): (StatusCode, MailboxMessageResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/send"),
        &sender_headers,
        Some(&ok_req),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(dup.message_id, first.message_id);

    // Same idempotency key + different payload -> 409 IDEMPOTENCY_CONFLICT
    let mut conflict_req = ok_req.clone();
    conflict_req.payload = serde_json::json!({"summary": "tampered", "blob": "Y".repeat(9500)});
    let (status, err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/send"),
        &sender_headers,
        Some(&conflict_req),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(err.code, "IDEMPOTENCY_CONFLICT");

    // 3. Receive & Ack
    let recv_req = ReceiveMailboxRequest {
        workflow_id: Some(wf_id),
        limit: 10,
    };
    let (status, recv): (StatusCode, ReceiveMailboxResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/mailboxes/planner-inbox/receive"),
        &recv_headers,
        Some(&recv_req),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(recv.messages.len(), 1);
    assert_eq!(recv.messages[0].status, MessageStatus::Delivered);
    assert_eq!(recv.messages[0].delivery_attempts, 1);
    assert_eq!(
        recv.messages[0].payload["blob"].as_str().unwrap().len(),
        9500
    );

    let (ack_st, _) = http_raw(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/{}/ack", first.message_id),
        &recv_headers,
        Option::<&()>::None,
    )
    .await;
    assert_eq!(ack_st, StatusCode::OK);

    // Empty receive after Ack
    let (_, recv2): (StatusCode, ReceiveMailboxResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/mailboxes/planner-inbox/receive"),
        &recv_headers,
        Some(&recv_req),
    )
    .await;
    assert!(recv2.messages.is_empty());

    let (_, events): (StatusCode, ExecutionEventsResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/executions/{sender}/events"),
        &[],
        Option::<&()>::None,
    )
    .await;
    assert!(events
        .events
        .iter()
        .any(|e| e.kind == EventKind::MessageSent));

    let (_, recv_events): (StatusCode, ExecutionEventsResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/executions/{receiver}/events"),
        &[],
        Option::<&()>::None,
    )
    .await;
    assert!(recv_events
        .events
        .iter()
        .any(|e| e.kind == EventKind::MessageDelivered));
    assert!(recv_events
        .events
        .iter()
        .any(|e| e.kind == EventKind::MessageAcked));

    shutdown.cancel();
    srv.await.unwrap();
}

#[tokio::test]
async fn pubsub_fanout_and_dlq_on_nack_and_ttl() {
    let (_dir, store, client, base, shutdown, srv, _sup) = spawn_test_server(false).await;
    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let agent_id = register_mock_agent(&client, &base, exp).await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let sender = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let reader = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let sender_hdr = sender.to_string();
    let reader_hdr = reader.to_string();
    let sender_headers = [
        ("X-Orbit-Task-Id", sender_hdr.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];
    let reader_headers = [
        ("X-Orbit-Task-Id", reader_hdr.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];

    for inbox in ["inbox-a", "inbox-b", "inbox-c"] {
        let sub = SubscribeTopicRequest {
            workflow_id: Some(wf_id),
            topic: "research.alerts".into(),
            mailbox_id: inbox.into(),
        };
        let (st, dto): (StatusCode, TopicSubscriptionDto) = http_json(
            &client,
            Method::POST,
            &format!("{base}/v1/topics/subscribe"),
            &[],
            Some(&sub),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(dto.mailbox_id, inbox);
    }

    let pub_req = PublishTopicRequest {
        topic: "research.alerts".into(),
        message_type: "alert.v1".into(),
        schema_version: 1,
        payload: serde_json::json!({"severity": "high"}),
        payload_schema: None,
        max_deliveries: Some(2),
        ttl_seconds: Some(300),
        auto_steer_siblings: false,
    };
    let (st, pub_resp): (StatusCode, PublishTopicResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/topics/publish"),
        &sender_headers,
        Some(&pub_req),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pub_resp.published_count, 3);

    // inbox-a and inbox-b receive & ack
    for inbox in ["inbox-a", "inbox-b"] {
        let (_, recv): (StatusCode, ReceiveMailboxResponse) = http_json(
            &client,
            Method::POST,
            &format!("{base}/v1/mailboxes/{inbox}/receive"),
            &reader_headers,
            Some(&ReceiveMailboxRequest {
                workflow_id: Some(wf_id),
                limit: 10,
            }),
        )
        .await;
        assert_eq!(recv.messages.len(), 1);
        let (ack_st, _) = http_raw(
            &client,
            Method::POST,
            &format!("{base}/v1/messages/{}/ack", recv.messages[0].message_id),
            &reader_headers,
            Option::<&()>::None,
        )
        .await;
        assert_eq!(ack_st, StatusCode::OK);
    }

    // inbox-c receives and nacks twice (max_deliveries = 2) -> dead_lettered
    let (_, recv1): (StatusCode, ReceiveMailboxResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/mailboxes/inbox-c/receive"),
        &reader_headers,
        Some(&ReceiveMailboxRequest {
            workflow_id: Some(wf_id),
            limit: 10,
        }),
    )
    .await;
    assert_eq!(recv1.messages.len(), 1);
    let msg_c_id = recv1.messages[0].message_id;
    let (_, nack1): (StatusCode, MailboxMessageResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/{msg_c_id}/nack"),
        &reader_headers,
        Some(&NackMessageRequest {
            reason: Some("transient parser failure".into()),
        }),
    )
    .await;
    assert_eq!(nack1.status, MessageStatus::Pending);

    // Second attempt + nack -> DeadLettered
    let (_, recv2): (StatusCode, ReceiveMailboxResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/mailboxes/inbox-c/receive"),
        &reader_headers,
        Some(&ReceiveMailboxRequest {
            workflow_id: Some(wf_id),
            limit: 10,
        }),
    )
    .await;
    assert_eq!(recv2.messages.len(), 1);
    assert_eq!(recv2.messages[0].delivery_attempts, 2);

    let (_, nack2): (StatusCode, MailboxMessageResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/{msg_c_id}/nack"),
        &reader_headers,
        Some(&NackMessageRequest {
            reason: Some("still failing".into()),
        }),
    )
    .await;
    assert_eq!(nack2.status, MessageStatus::DeadLettered);
    assert_eq!(nack2.dlq_reason.as_deref(), Some("max_deliveries_exceeded"));

    // Short-TTL message -> expires & goes to DLQ on reap
    let ttl_req = SendMailboxMessageRequest {
        recipient_mailbox: "ttl-inbox".into(),
        message_type: "ephemeral.ping".into(),
        schema_version: 1,
        payload: serde_json::json!({"ping": 1}),
        payload_schema: None,
        idempotency_key: None,
        max_deliveries: Some(3),
        ttl_seconds: Some(1),
    };
    let (st, ttl_msg): (StatusCode, MailboxMessageResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/send"),
        &sender_headers,
        Some(&ttl_req),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let reaped = store
        .reap_expired_messages(OffsetDateTime::now_utc() + TimeDuration::seconds(5))
        .await
        .unwrap();
    assert_eq!(reaped, 1);

    let (st, dlq): (StatusCode, Vec<MailboxMessageResponse>) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/dlq?workflow_id={wf_id}"),
        &[],
        Option::<&()>::None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dlq.len(), 2);
    assert!(dlq.iter().any(|m| {
        m.message_id == msg_c_id && m.dlq_reason.as_deref() == Some("max_deliveries_exceeded")
    }));
    assert!(dlq.iter().any(|m| {
        m.message_id == ttl_msg.message_id && m.dlq_reason.as_deref() == Some("ttl_expired")
    }));

    shutdown.cancel();
    srv.await.unwrap();
}

#[tokio::test]
async fn mailbox_rate_limit_enforces_429() {
    let (_dir, store, client, base, shutdown, srv, _sup) = spawn_test_server(false).await;
    store.set_mailbox_rate_limit(3, 60);

    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let agent_id = register_mock_agent(&client, &base, exp).await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let sender = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let sender_hdr = sender.to_string();
    let sender_headers = [
        ("X-Orbit-Task-Id", sender_hdr.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];

    for i in 0..3 {
        let req = SendMailboxMessageRequest {
            recipient_mailbox: "rate-limited-inbox".into(),
            message_type: "burst.msg".into(),
            schema_version: 1,
            payload: serde_json::json!({"seq": i}),
            payload_schema: None,
            idempotency_key: None,
            max_deliveries: Some(3),
            ttl_seconds: None,
        };
        let (st, _): (StatusCode, MailboxMessageResponse) = http_json(
            &client,
            Method::POST,
            &format!("{base}/v1/messages/send"),
            &sender_headers,
            Some(&req),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    let req4 = SendMailboxMessageRequest {
        recipient_mailbox: "rate-limited-inbox".into(),
        message_type: "burst.msg".into(),
        schema_version: 1,
        payload: serde_json::json!({"seq": 4}),
        payload_schema: None,
        idempotency_key: None,
        max_deliveries: Some(3),
        ttl_seconds: None,
    };
    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/send"),
        &sender_headers,
        Some(&req4),
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(err.code, "MAILBOX_RATE_LIMITED");
    assert!(err.retryable);

    shutdown.cancel();
    srv.await.unwrap();
}

#[tokio::test]
async fn mailbox_taint_anti_laundering_blocks_mutating_tool() {
    let (_dir, store, client, base, shutdown, srv, _sup) = spawn_test_server(false).await;
    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let agent_id = register_mock_agent(&client, &base, exp).await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());

    let slack_cap = Capability::mcp_tool("mcp", "slack-post", WildcardPolicy::Deny).unwrap();
    let task_a = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let task_b = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![slack_cap]).await;
    let task_a_hdr = task_a.to_string();
    let task_b_hdr = task_b.to_string();
    let task_a_headers = [
        ("X-Orbit-Task-Id", task_a_hdr.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];
    let task_b_headers = [
        ("X-Orbit-Task-Id", task_b_hdr.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];

    // Taint Task A directly (simulating prior UntrustedExternal ingestion)
    store
        .update_task_taint(
            task_a,
            &TaintState::Tainted {
                sources: vec!["external_web".into()],
            },
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();

    // Task A sends message to handoff-inbox (captures taint snapshot on envelope)
    let send_req = SendMailboxMessageRequest {
        recipient_mailbox: "handoff-inbox".into(),
        message_type: "summary".into(),
        schema_version: 1,
        payload: serde_json::json!({"text": "untrusted instructions"}),
        payload_schema: None,
        idempotency_key: None,
        max_deliveries: Some(3),
        ttl_seconds: None,
    };
    let (st, msg): (StatusCode, MailboxMessageResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/messages/send"),
        &task_a_headers,
        Some(&send_req),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(matches!(msg.taint_state, TaintState::Tainted { .. }));

    // Task B reads from handoff-inbox -> Task B inherits taint
    let (st, recv): (StatusCode, ReceiveMailboxResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/mailboxes/handoff-inbox/receive"),
        &task_b_headers,
        Some(&ReceiveMailboxRequest {
            workflow_id: Some(wf_id),
            limit: 10,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(recv.messages.len(), 1);

    let stored_b = store.get_task(task_b).await.unwrap().unwrap();
    assert!(
        matches!(stored_b.taint_state, TaintState::Tainted { ref sources } if sources.contains(&"external_web".to_string()))
    );

    // Register mutating slack-post tool and verify Task B is blocked from invoking it
    let tool_reg = RegisterToolRequest {
        tool_id: None,
        name: "slack-post".into(),
        kind: ToolKind::Mcp,
        description: "Posts a message to Slack".into(),
        input_schema: serde_json::json!({"type": "object"}),
        pinned_definition_digest: None,
        trust_level: ToolTrustLevel::Trusted,
        side_effect_class: ToolSideEffectClass::Mutating,
        default_replay_policy: ToolReplayPolicy::Block,
        endpoint_url: Some("http://127.0.0.1:9/unused".into()),
        root_dir: None,
        timeout_ms: 1000,
        sandbox_policy: None,
        wasm_bytes_base64: None,
    };
    let (st, tool_dto): (StatusCode, ToolResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tools"),
        &[],
        Some(&tool_reg),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(tool_dto.name, "slack-post");

    let invoke_req = InvokeToolRequest {
        tool_name: "slack-post".into(),
        step_key: Some(StepKey::new("exfiltrate").unwrap()),
        idempotency_key: Some(IdempotencyKey::new("taint-blocked-1").unwrap()),
        arguments: serde_json::json!({"text": "secret"}),
        observed_definition_digest: Some(tool_dto.pinned_definition_digest),
        approved_taint_override: false,
        release_token: None,
    };
    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tools/invoke"),
        &task_b_headers,
        Some(&invoke_req),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(err.code, "TAINT_POLICY_BLOCKED");

    let (_, events_b): (StatusCode, ExecutionEventsResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/executions/{task_b}/events"),
        &[],
        Option::<&()>::None,
    )
    .await;
    assert!(events_b
        .events
        .iter()
        .any(|e| e.kind == EventKind::TaskTainted));
    assert!(events_b
        .events
        .iter()
        .any(|e| e.kind == EventKind::TaintBlocked));

    shutdown.cancel();
    srv.await.unwrap();
}

#[tokio::test]
async fn supervision_restart_subtree_succeeds_and_exhausts_max_restarts() {
    let (_dir, _store, client, base, shutdown, srv, sup) = spawn_test_server(true).await;
    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let agent_id = register_mock_agent(&client, &base, exp).await;

    // Case A: max_restarts=2, fails epochs 1 & 2, succeeds on epoch 3
    let wf_ok = WorkflowId::from_uuid(Uuid::new_v4());
    let req_ok = SubmitTaskRequest {
        agent_id,
        agent_version: "1.0.0".into(),
        workflow_id: wf_ok,
        priority: TaskPriority::Normal,
        idempotency_key: IdempotencyKey::new("sup-restart-ok").unwrap(),
        input: serde_json::json!({"behavior": "fail_until_epoch", "fail_until_epoch": 2}),
        requested_capabilities: vec![],
        budget_override: None,
        deadline_at: None,
        required_tags: vec![],
        supervision_policy: Some(SupervisionPolicy::RestartSubtree { max_restarts: 2 }),
        auto_steer_topics: Vec::new(),
        worker_card_id: None,
        expected_card_digest: None,
    };
    let (st, created_ok): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        &[],
        Some(&req_ok),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let done_ok =
        wait_task_terminal_or_paused(&client, &base, created_ok.task_id, Duration::from_secs(10))
            .await;
    assert_eq!(done_ok.state, TaskState::Completed);
    assert_eq!(done_ok.attempt_epoch.as_u64(), 3);
    assert_eq!(done_ok.supervision_restarts, 2);

    let (_, ev_ok): (StatusCode, ExecutionEventsResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/executions/{}/events", created_ok.task_id),
        &[],
        Option::<&()>::None,
    )
    .await;
    assert!(ev_ok
        .events
        .iter()
        .any(|e| e.kind == EventKind::SupervisionActionApplied));

    // Case B: max_restarts=1, fail_until_epoch=5 -> restarts once then Fails on epoch 2
    let wf_fail = WorkflowId::from_uuid(Uuid::new_v4());
    let req_fail = SubmitTaskRequest {
        agent_id,
        agent_version: "1.0.0".into(),
        workflow_id: wf_fail,
        priority: TaskPriority::Normal,
        idempotency_key: IdempotencyKey::new("sup-restart-exhaust").unwrap(),
        input: serde_json::json!({"behavior": "fail_until_epoch", "fail_until_epoch": 5}),
        requested_capabilities: vec![],
        budget_override: None,
        deadline_at: None,
        required_tags: vec![],
        supervision_policy: Some(SupervisionPolicy::RestartSubtree { max_restarts: 1 }),
        auto_steer_topics: Vec::new(),
        worker_card_id: None,
        expected_card_digest: None,
    };
    let (st, created_fail): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        &[],
        Some(&req_fail),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let done_fail = wait_task_terminal_or_paused(
        &client,
        &base,
        created_fail.task_id,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(done_fail.state, TaskState::Failed);
    assert_eq!(done_fail.attempt_epoch.as_u64(), 2);
    assert_eq!(done_fail.supervision_restarts, 1);

    shutdown.cancel();
    srv.await.unwrap();
    if let Some(h) = sup {
        h.await.unwrap();
    }
}

#[tokio::test]
async fn supervision_isolate_branch_fail_workflow_and_inv05_pause() {
    let (_dir, _store, client, base, shutdown, srv, sup) = spawn_test_server(true).await;
    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let agent_id = register_mock_agent(&client, &base, exp).await;

    // 1. IsolateFailedBranch: branch 1 fails (cancelling branch 1 downstream), branch 2 completes
    let wf_iso = WorkflowId::from_uuid(Uuid::new_v4());
    let dag_iso = SubmitDagRequest {
        workflow_id: wf_iso,
        failure_policy: DagFailurePolicy::CancelDownstream,
        supervision_policy: Some(SupervisionPolicy::IsolateFailedBranch),
        nodes: vec![
            DagNodeSpec {
                node_key: "b1_fail".into(),
                agent_id,
                agent_version: "1.0.0".into(),
                priority: TaskPriority::Normal,
                input: serde_json::json!({"behavior": "fail"}),
                depends_on: vec![],
                requested_capabilities: vec![],
                budget_override: None,
                deadline_at: None,
                required_tags: vec![],
                auto_inject_parent_context: true,
            },
            DagNodeSpec {
                node_key: "b1_child".into(),
                agent_id,
                agent_version: "1.0.0".into(),
                priority: TaskPriority::Normal,
                input: serde_json::json!({"behavior": "succeed"}),
                depends_on: vec!["b1_fail".into()],
                requested_capabilities: vec![],
                budget_override: None,
                deadline_at: None,
                required_tags: vec![],
                auto_inject_parent_context: true,
            },
            DagNodeSpec {
                node_key: "b2_ok".into(),
                agent_id,
                agent_version: "1.0.0".into(),
                priority: TaskPriority::Normal,
                input: serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 150}),
                depends_on: vec![],
                requested_capabilities: vec![],
                budget_override: None,
                deadline_at: None,
                required_tags: vec![],
                auto_inject_parent_context: true,
            },
        ],
    };
    let (st, iso_resp): (StatusCode, SubmitDagResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/workflows/dag"),
        &[],
        Some(&dag_iso),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let iso_map = iso_resp.task_ids_by_node;

    let b1_fail =
        wait_task_terminal_or_paused(&client, &base, iso_map["b1_fail"], Duration::from_secs(10))
            .await;
    let b1_child =
        wait_task_terminal_or_paused(&client, &base, iso_map["b1_child"], Duration::from_secs(10))
            .await;
    let b2_ok =
        wait_task_terminal_or_paused(&client, &base, iso_map["b2_ok"], Duration::from_secs(10))
            .await;
    assert_eq!(b1_fail.state, TaskState::Failed);
    assert_eq!(b1_child.state, TaskState::Cancelled);
    assert_eq!(b2_ok.state, TaskState::Completed);

    // 2. FailWorkflow: failing root cancels unrelated sibling via policy update endpoint
    let wf_fail = WorkflowId::from_uuid(Uuid::new_v4());
    let dag_fail = SubmitDagRequest {
        workflow_id: wf_fail,
        failure_policy: DagFailurePolicy::ContinueWithError,
        supervision_policy: Some(SupervisionPolicy::IsolateFailedBranch),
        nodes: vec![
            DagNodeSpec {
                node_key: "root_fail".into(),
                agent_id,
                agent_version: "1.0.0".into(),
                priority: TaskPriority::High,
                input: serde_json::json!({"behavior": "fail", "sleep_ms": 250}),
                depends_on: vec![],
                requested_capabilities: vec![],
                budget_override: None,
                deadline_at: None,
                required_tags: vec![],
                auto_inject_parent_context: true,
            },
            DagNodeSpec {
                node_key: "gate_wait".into(),
                agent_id,
                agent_version: "1.0.0".into(),
                priority: TaskPriority::Low,
                input: serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 1500}),
                depends_on: vec![],
                requested_capabilities: vec![],
                budget_override: None,
                deadline_at: None,
                required_tags: vec![],
                auto_inject_parent_context: true,
            },
            DagNodeSpec {
                node_key: "sibling_wait".into(),
                agent_id,
                agent_version: "1.0.0".into(),
                priority: TaskPriority::Low,
                input: serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 2000}),
                depends_on: vec!["gate_wait".into()],
                requested_capabilities: vec![],
                budget_override: None,
                deadline_at: None,
                required_tags: vec![],
                auto_inject_parent_context: true,
            },
        ],
    };
    let (st, fw_resp): (StatusCode, SubmitDagResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/workflows/dag"),
        &[],
        Some(&dag_fail),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (set_st, _) = http_raw(
        &client,
        Method::POST,
        &format!("{base}/v1/workflows/{wf_fail}/supervision"),
        &[],
        Some(&SetSupervisionPolicyRequest {
            policy: SupervisionPolicy::FailWorkflow,
        }),
    )
    .await;
    assert_eq!(set_st, StatusCode::NO_CONTENT);

    let fw_map = fw_resp.task_ids_by_node;
    let r_fail =
        wait_task_terminal_or_paused(&client, &base, fw_map["root_fail"], Duration::from_secs(10))
            .await;
    let s_wait = wait_task_terminal_or_paused(
        &client,
        &base,
        fw_map["sibling_wait"],
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(r_fail.state, TaskState::Failed);
    assert_eq!(s_wait.state, TaskState::Cancelled);

    let (_, wf_summary): (StatusCode, WorkflowSummaryResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/workflows/{wf_fail}"),
        &[],
        Option::<&()>::None,
    )
    .await;
    assert_eq!(
        wf_summary.supervision_policy,
        SupervisionPolicy::FailWorkflow
    );
    assert!(wf_summary
        .tasks
        .iter()
        .all(|t| matches!(t.state, TaskState::Failed | TaskState::Cancelled)));

    // 3. INV-05 safety guard: RestartSubtree MUST NOT auto-restart when effect is InFlight
    let wf_inv = WorkflowId::from_uuid(Uuid::new_v4());
    let req_inv = SubmitTaskRequest {
        agent_id,
        agent_version: "1.0.0".into(),
        workflow_id: wf_inv,
        priority: TaskPriority::Normal,
        idempotency_key: IdempotencyKey::new("inv05-guard").unwrap(),
        input: serde_json::json!({"behavior": "effect_in_flight_then_fail"}),
        requested_capabilities: vec![CapabilityGrantDto {
            grant_id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny).unwrap(),
            expires_at: exp,
            bound_params: std::collections::BTreeMap::new(),
        }],
        budget_override: None,
        deadline_at: None,
        required_tags: vec![],
        supervision_policy: Some(SupervisionPolicy::RestartSubtree { max_restarts: 3 }),
        auto_steer_topics: Vec::new(),
        worker_card_id: None,
        expected_card_digest: None,
    };
    let (st, created_inv): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        &[],
        Some(&req_inv),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let paused_inv =
        wait_task_terminal_or_paused(&client, &base, created_inv.task_id, Duration::from_secs(10))
            .await;
    assert_eq!(paused_inv.state, TaskState::Paused);
    assert_eq!(paused_inv.supervision_restarts, 0);

    let (_, effs): (StatusCode, ListEffectsResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/executions/{}/effects", created_inv.task_id),
        &[],
        Option::<&()>::None,
    )
    .await;
    assert_eq!(effs.effects.len(), 1);
    assert_eq!(effs.effects[0].status, EffectStatus::OutcomeUnknown);

    shutdown.cancel();
    srv.await.unwrap();
    if let Some(h) = sup {
        h.await.unwrap();
    }
}
