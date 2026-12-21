//! Contract round-trip, oversized-frame rejection, and golden JSON fixture tests.

use orbit_core::{AttemptEpoch, CoreError};
use orbit_protocol::{
    decode_frame, encode_frame, ApiErrorResponse, IpcEnvelope, IpcFrameError, IpcMessage,
    RegisterAgentRequest, SubmitTaskRequest, MAX_IPC_FRAME_BYTES, PROTOCOL_VERSION,
};
use time::OffsetDateTime;
use uuid::Uuid;

#[test]
fn golden_v1_json_fixtures_roundtrip() {
    let reg_json = include_str!("../../../protocol/schemas/v1/register_agent_request.json");
    let reg: RegisterAgentRequest = serde_json::from_str(reg_json).expect("valid register fixture");
    let reg_rt: RegisterAgentRequest =
        serde_json::from_str(&serde_json::to_string(&reg).unwrap()).unwrap();
    assert_eq!(reg, reg_rt);

    let sub_json = include_str!("../../../protocol/schemas/v1/submit_task_request.json");
    let sub: SubmitTaskRequest = serde_json::from_str(sub_json).expect("valid submit fixture");
    let sub_rt: SubmitTaskRequest =
        serde_json::from_str(&serde_json::to_string(&sub).unwrap()).unwrap();
    assert_eq!(sub, sub_rt);

    let ipc_json = include_str!("../../../protocol/schemas/v1/ipc_envelope_dispatch.json");
    let ipc: IpcEnvelope = serde_json::from_str(ipc_json).expect("valid ipc fixture");
    let ipc_rt: IpcEnvelope = serde_json::from_str(&serde_json::to_string(&ipc).unwrap()).unwrap();
    assert_eq!(ipc, ipc_rt);

    let err_json = include_str!("../../../protocol/schemas/v1/api_error_response.json");
    let err: ApiErrorResponse = serde_json::from_str(err_json).expect("valid error fixture");
    assert_eq!(err.code, "STALE_EPOCH");
    assert!(!err.retryable);
}

#[test]
fn api_error_maps_core_error_retryability_and_codes() {
    let req_id = Uuid::from_u128(42);
    let stale = ApiErrorResponse::from_core(
        &CoreError::StaleEpoch {
            expected: AttemptEpoch::new(2),
            presented: AttemptEpoch::new(1),
        },
        Some(req_id),
    );
    assert_eq!(stale.code, "STALE_EPOCH");
    assert!(!stale.retryable);
    assert_eq!(stale.request_id, Some(req_id));

    let rate = ApiErrorResponse::from_core(
        &CoreError::RateLimited {
            reason: "429".into(),
        },
        None,
    );
    assert_eq!(rate.code, "RATE_LIMITED");
    assert!(rate.retryable);
}

#[test]
fn ipc_frame_encode_decode_and_oversized_rejection() {
    let env = IpcEnvelope {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: Uuid::from_u128(1),
        correlation_id: Uuid::from_u128(2),
        task_id: None,
        attempt_epoch: None,
        traceparent: None,
        sent_at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        payload: IpcMessage::Ack {
            acked_request_id: Uuid::from_u128(1),
        },
    };

    let frame = encode_frame(&env, MAX_IPC_FRAME_BYTES).unwrap();
    let decoded = decode_frame(&frame, MAX_IPC_FRAME_BYTES).unwrap();
    assert_eq!(decoded, env);

    // Oversized header rejected BEFORE allocation/parsing (even with no payload bytes)
    let huge_len = (MAX_IPC_FRAME_BYTES as u32 + 1).to_be_bytes();
    let err = decode_frame(&huge_len, MAX_IPC_FRAME_BYTES).unwrap_err();
    assert_eq!(
        err,
        IpcFrameError::FrameTooLarge {
            len: MAX_IPC_FRAME_BYTES + 1,
            max: MAX_IPC_FRAME_BYTES,
        }
    );

    // Encode rejects payload exceeding custom max_bytes
    let err_enc = encode_frame(&env, 16).unwrap_err();
    assert!(matches!(err_enc, IpcFrameError::FrameTooLarge { .. }));
}

#[test]
fn step33_blackboard_and_lease_dtos_roundtrip() {
    use orbit_protocol::{
        AcquireLeaseRequest, ConflictPolicy, PutStateRequest, StateAcl, StateScope, StateTxOp,
        StateTxRequest,
    };

    let req = PutStateRequest {
        value: serde_json::json!({"count": 1}),
        expected_version: 0,
        conflict_policy: Some(ConflictPolicy::StructuredMerge),
        acl: Some(StateAcl::default_for_scope(StateScope::Workflow, "task-1")),
        base_value: Some(serde_json::json!({"count": 0})),
        ttl_seconds: Some(60),
        summary: Some("step33 count".into()),
        tags: vec!["counter".into()],
        embedding: None,
        embedding_model: None,
    };
    let s = serde_json::to_string(&req).unwrap();
    let rt: PutStateRequest = serde_json::from_str(&s).unwrap();
    assert_eq!(req, rt);

    let tx = StateTxRequest {
        operations: vec![
            StateTxOp::Put {
                scope: StateScope::Workflow,
                scope_id: "wf1".into(),
                key: "k1".into(),
                value: serde_json::json!({"ok": true}),
                expected_version: 0,
                conflict_policy: None,
                acl: None,
                base_value: None,
                ttl_seconds: None,
                summary: None,
                tags: vec![],
            },
            StateTxOp::Delete {
                scope: StateScope::Workflow,
                scope_id: "wf1".into(),
                key: "k2".into(),
                expected_version: Some(1),
            },
        ],
    };
    let txs = serde_json::to_string(&tx).unwrap();
    let tx_rt: StateTxRequest = serde_json::from_str(&txs).unwrap();
    assert_eq!(tx, tx_rt);

    let lease = AcquireLeaseRequest {
        resource_key: "state:workflow:wf1:k1".into(),
        ttl_seconds: 30,
    };
    let ls = serde_json::to_string(&lease).unwrap();
    let l_rt: AcquireLeaseRequest = serde_json::from_str(&ls).unwrap();
    assert_eq!(lease, l_rt);
}

#[test]
fn step34_mailbox_and_supervision_dtos_roundtrip() {
    use orbit_core::SupervisionPolicy;
    use orbit_protocol::{
        PublishTopicRequest, SendMailboxMessageRequest, SetSupervisionPolicyRequest,
        SubscribeTopicRequest,
    };

    let send = SendMailboxMessageRequest {
        recipient_mailbox: "planner.inbox".into(),
        message_type: "research.result".into(),
        schema_version: 1,
        payload: serde_json::json!({"ok": true}),
        payload_schema: Some(serde_json::json!({"type": "object", "required": ["ok"]})),
        idempotency_key: None,
        max_deliveries: Some(3),
        ttl_seconds: Some(60),
    };
    let s = serde_json::to_string(&send).unwrap();
    let send_rt: SendMailboxMessageRequest = serde_json::from_str(&s).unwrap();
    assert_eq!(send, send_rt);

    let sub = SubscribeTopicRequest {
        topic: "research.findings".into(),
        mailbox_id: "critic.inbox".into(),
        workflow_id: None,
    };
    assert_eq!(
        sub,
        serde_json::from_str(&serde_json::to_string(&sub).unwrap()).unwrap()
    );

    let pub_req = PublishTopicRequest {
        topic: "research.findings".into(),
        message_type: "finding".into(),
        schema_version: 2,
        payload: serde_json::json!({"score": 10}),
        payload_schema: None,
        max_deliveries: None,
        ttl_seconds: None,
        auto_steer_siblings: true,
    };
    assert_eq!(
        pub_req,
        serde_json::from_str(&serde_json::to_string(&pub_req).unwrap()).unwrap()
    );

    let sup = SetSupervisionPolicyRequest {
        policy: SupervisionPolicy::RestartSubtree { max_restarts: 2 },
    };
    assert_eq!(
        sup,
        serde_json::from_str(&serde_json::to_string(&sup).unwrap()).unwrap()
    );
}
