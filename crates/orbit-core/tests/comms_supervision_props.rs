//! Pure unit & property tests for `orbit-core::comms`:
//! message schema validation, delivery/ack/nack FSM, TTL expiry -> DLQ,
//! max_deliveries exhaustion -> DLQ, sliding-window rate limits, and
//! workflow subtree supervision including the `INV-05` guard.

use proptest::prelude::*;
use serde_json::json;
use time::{Duration as TimeDuration, OffsetDateTime};
use uuid::Uuid;

use orbit_core::{
    check_mailbox_rate_limit, evaluate_supervision, validate_mailbox_or_topic_name,
    validate_payload_against_schema, CoreError, MessageEnvelope, MessageId, MessageStatus,
    SupervisionDecision, SupervisionPolicy, TaintState, TaskId, WorkflowId,
};

fn make_msg(max_deliveries: u32, expires_at: Option<OffsetDateTime>) -> MessageEnvelope {
    let now = OffsetDateTime::UNIX_EPOCH + TimeDuration::seconds(1_000);
    MessageEnvelope {
        message_id: MessageId::from_uuid(Uuid::new_v4()),
        workflow_id: WorkflowId::from_uuid(Uuid::new_v4()),
        sender_task_id: TaskId::from_uuid(Uuid::new_v4()),
        recipient_mailbox: "worker.inbox".to_string(),
        topic: None,
        message_type: "research.finding".to_string(),
        schema_version: 1,
        payload_schema_json: None,
        idempotency_key: None,
        taint_state: TaintState::Clean,
        delivery_attempts: 0,
        max_deliveries,
        status: MessageStatus::Pending,
        dlq_reason: None,
        created_at: now,
        expires_at,
    }
}

#[test]
fn schema_validation_and_mailbox_name_guards() {
    assert!(validate_mailbox_or_topic_name("research.findings", "topic").is_ok());
    assert!(validate_mailbox_or_topic_name("", "mailbox").is_err());
    assert!(validate_mailbox_or_topic_name("../secret", "mailbox").is_err());
    assert!(validate_mailbox_or_topic_name("bad topic", "topic").is_err());
    assert!(validate_mailbox_or_topic_name("wild.*", "topic").is_err());

    let schema = json!({
        "type": "object",
        "required": ["summary", "score"],
        "properties": {
            "summary": {"type": "string"},
            "score": {"type": "integer"}
        }
    });
    assert!(
        validate_payload_against_schema(&json!({"summary": "ok", "score": 9}), Some(&schema))
            .is_ok()
    );

    let err_missing =
        validate_payload_against_schema(&json!({"summary": "ok"}), Some(&schema)).unwrap_err();
    assert_eq!(err_missing.code(), "MESSAGE_SCHEMA_INVALID");
    assert!(!err_missing.is_retryable());

    let err_type = validate_payload_against_schema(
        &json!({"summary": "ok", "score": "not-int"}),
        Some(&schema),
    )
    .unwrap_err();
    assert_eq!(err_type.code(), "MESSAGE_SCHEMA_INVALID");
}

#[test]
fn message_ttl_expiry_max_deliveries_dlq_and_rate_limit() {
    let base = OffsetDateTime::UNIX_EPOCH + TimeDuration::seconds(1_000);

    // 1. max_deliveries = 2: deliver -> nack (Pending), deliver -> nack (DeadLettered)
    let mut m = make_msg(2, Some(base + TimeDuration::seconds(60)));
    m.mark_delivered(base).unwrap();
    assert_eq!(m.delivery_attempts, 1);
    assert_eq!(m.status, MessageStatus::Delivered);
    assert_eq!(
        m.nack("worker error 1", base).unwrap(),
        MessageStatus::Pending
    );

    m.mark_delivered(base).unwrap();
    assert_eq!(m.delivery_attempts, 2);
    assert_eq!(
        m.nack("worker error 2", base).unwrap(),
        MessageStatus::DeadLettered
    );
    assert_eq!(m.dlq_reason.as_deref(), Some("max_deliveries_exceeded"));
    assert!(matches!(
        m.mark_delivered(base),
        Err(CoreError::MessageNotDeliverable { .. })
    ));

    // 2. TTL expiry moves message to Expired with dlq_reason = "ttl_expired"
    let mut m_exp = make_msg(3, Some(base + TimeDuration::seconds(5)));
    let err = m_exp
        .mark_delivered(base + TimeDuration::seconds(10))
        .unwrap_err();
    assert_eq!(err.code(), "MESSAGE_NOT_DELIVERABLE");
    assert_eq!(m_exp.status, MessageStatus::Expired);
    assert_eq!(m_exp.dlq_reason.as_deref(), Some("ttl_expired"));

    // 3. Sliding window rate limit rejects bursts as retryable MAILBOX_RATE_LIMITED
    let recent = vec![
        base + TimeDuration::seconds(1),
        base + TimeDuration::seconds(2),
        base + TimeDuration::seconds(3),
    ];
    let rl_err = check_mailbox_rate_limit(
        "worker.inbox",
        &recent,
        3,
        10,
        base + TimeDuration::seconds(5),
    )
    .unwrap_err();
    assert_eq!(rl_err.code(), "MAILBOX_RATE_LIMITED");
    assert!(rl_err.is_retryable());
}

#[test]
fn supervision_policies_and_inv05_guard() {
    let failed = TaskId::from_uuid(Uuid::new_v4());
    let child = TaskId::from_uuid(Uuid::new_v4());
    let unrelated = TaskId::from_uuid(Uuid::new_v4());
    let subtree = vec![failed, child];
    let wf_all = vec![failed, child, unrelated];

    // Hard INV-05 rule: outcome_unknown forbids RestartSubtree
    let inv05 = evaluate_supervision(
        SupervisionPolicy::RestartSubtree { max_restarts: 5 },
        failed,
        true,
        0,
        &subtree,
        &wf_all,
    );
    assert!(matches!(
        inv05,
        SupervisionDecision::EscalatePaused { task_id, .. } if task_id == failed
    ));

    // IsolateFailedBranch cancels only subtree, sparing unrelated
    let iso = evaluate_supervision(
        SupervisionPolicy::IsolateFailedBranch,
        failed,
        false,
        0,
        &subtree,
        &wf_all,
    );
    assert_eq!(
        iso,
        SupervisionDecision::IsolateFailedBranch {
            failed_task_id: failed,
            cancel_subtree_ids: vec![child],
        }
    );

    // FailWorkflow cancels every other workflow task
    let fw = evaluate_supervision(
        SupervisionPolicy::FailWorkflow,
        failed,
        false,
        0,
        &subtree,
        &wf_all,
    );
    assert_eq!(
        fw,
        SupervisionDecision::FailWorkflow {
            failed_task_id: failed,
            cancel_task_ids: vec![child, unrelated],
        }
    );

    // RestartSubtree restarts while < max_restarts, then EscalateFailed
    let r1 = evaluate_supervision(
        SupervisionPolicy::RestartSubtree { max_restarts: 2 },
        failed,
        false,
        1,
        &subtree,
        &wf_all,
    );
    assert_eq!(
        r1,
        SupervisionDecision::RestartTasks {
            task_ids: vec![failed, child],
            next_restart_count: 2,
        }
    );

    let r_exhausted = evaluate_supervision(
        SupervisionPolicy::RestartSubtree { max_restarts: 2 },
        failed,
        false,
        2,
        &subtree,
        &wf_all,
    );
    assert!(matches!(
        r_exhausted,
        SupervisionDecision::EscalateFailed { task_id, .. } if task_id == failed
    ));
}

proptest! {
    #[test]
    fn prop_restart_subtree_never_exceeds_max_and_always_honors_inv05(
        max_restarts in 0u32..10,
        current_restarts in 0u32..15,
        has_unknown in any::<bool>(),
    ) {
        let failed = TaskId::from_uuid(Uuid::new_v4());
        let d = evaluate_supervision(
            SupervisionPolicy::RestartSubtree { max_restarts },
            failed,
            has_unknown,
            current_restarts,
            &[failed],
            &[failed],
        );
        if has_unknown {
            let is_paused = matches!(d, SupervisionDecision::EscalatePaused { .. });
            prop_assert!(is_paused);
        } else if current_restarts < max_restarts {
            prop_assert_eq!(
                d,
                SupervisionDecision::RestartTasks {
                    task_ids: vec![failed],
                    next_restart_count: current_restarts + 1,
                }
            );
        } else {
            let is_failed = matches!(d, SupervisionDecision::EscalateFailed { .. });
            prop_assert!(is_failed);
        }
    }
}
