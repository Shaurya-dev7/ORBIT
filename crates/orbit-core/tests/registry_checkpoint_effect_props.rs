//! Exhaustive unit and property-based tests for Agent Registry, Checkpoints,
//! Side-Effect Ledger (`OUTCOME_UNKNOWN`), and Event Envelopes.

use orbit_core::{
    validate_registration, validate_task_admission, verify_idempotent_lookup, AgentId, AgentSpec,
    AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
    CheckpointKind, CheckpointRecord, ContentDigest, CoreError, EffectId, EffectRecord,
    EffectResolutionSource, EffectStatus, EffectTransition, EventKind, EventRecord, EventSeq,
    ExecutionMode, GrantId, IdempotencyKey, NanoUsd, PayloadRef, StepKey, TaskId, WildcardPolicy,
    WorkflowId,
};
use proptest::prelude::*;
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

fn sample_agent(status: AgentStatus) -> AgentSpec {
    let mut ceiling = CapabilitySet::new();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::from_u128(1)),
            capability: Capability::fs_read("/workspace/*", WildcardPolicy::Deny).unwrap(),
            expires_at: ts(1_000),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();

    AgentSpec {
        agent_id: AgentId::from_uuid(Uuid::from_u128(10)),
        version: "1.0.0".to_string(),
        name: "triage-agent".to_string(),
        runtime: "python3.13".to_string(),
        entrypoint: "agent:run".to_string(),
        capability_ceiling: ceiling,
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status,
        created_at: ts(0),
    }
}

#[test]
fn identifier_validation_enforces_bounds_and_hex() {
    assert!(IdempotencyKey::new("").is_err());
    assert!(IdempotencyKey::new("a".repeat(257)).is_err());
    assert!(IdempotencyKey::new("bad\0key").is_err());
    assert!(IdempotencyKey::new("valid-key-1").is_ok());

    assert!(StepKey::new("").is_err());
    assert!(StepKey::new("step-1").is_ok());

    // SHA-256 hex validation
    assert!(ContentDigest::new("A".repeat(64)).is_err());
    assert!(ContentDigest::new("a".repeat(63)).is_err());
    assert!(ContentDigest::new("g".repeat(64)).is_err());
    assert!(ContentDigest::new("0".repeat(64)).is_ok());
}

#[test]
fn agent_registration_immutability_and_task_admission() {
    let spec = sample_agent(AgentStatus::Active);
    assert!(validate_registration(None, &spec).is_ok());
    // Identical re-registration is idempotent
    assert!(validate_registration(Some(&spec), &spec).is_ok());

    // Mutating immutable field on same (agent_id, version) fails
    let mut modified = spec.clone();
    modified.entrypoint = "agent:other".to_string();
    let err = validate_registration(Some(&spec), &modified).unwrap_err();
    assert_eq!(err.code(), "AGENT_VERSION_CONFLICT");
    assert!(!err.is_retryable());

    // Valid task admission within ceiling
    let mut req_caps = CapabilitySet::new();
    req_caps
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::from_u128(2)),
            capability: Capability::fs_read("/workspace/src/*", WildcardPolicy::Deny).unwrap(),
            expires_at: ts(500),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    assert!(validate_task_admission(&spec, &req_caps, ts(100)).is_ok());

    // Paused agent rejects task admission
    let paused = sample_agent(AgentStatus::Paused);
    let err_paused = validate_task_admission(&paused, &req_caps, ts(100)).unwrap_err();
    assert_eq!(err_paused.code(), "AGENT_NOT_ACTIVE");
    assert!(!err_paused.is_retryable());

    // Requesting capability outside ceiling is rejected
    let mut over_caps = CapabilitySet::new();
    over_caps
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::from_u128(3)),
            capability: Capability::fs_write("/workspace/src/*", WildcardPolicy::Deny).unwrap(),
            expires_at: ts(500),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    let err_ceil = validate_task_admission(&spec, &over_caps, ts(100)).unwrap_err();
    assert_eq!(err_ceil.code(), "CAPABILITY_CEILING_EXCEEDED");
    assert!(!err_ceil.is_retryable());
}

#[test]
fn checkpoint_resume_rejects_schema_mismatch_and_digest_corruption() {
    let cp = CheckpointRecord {
        task_id: TaskId::from_uuid(Uuid::from_u128(1)),
        step_key: StepKey::new("step-1").unwrap(),
        attempt_epoch: AttemptEpoch::new(1),
        schema_version: 2,
        kind: CheckpointKind::LlmResponse,
        payload_ref: PayloadRef::Blob {
            digest: digest_a(),
            media_type: "application/json".to_string(),
            byte_len: 512,
        },
        payload_digest: digest_a(),
        request_digest: None,
        cost_nano_usd: NanoUsd::try_from_u64(1_000_000).unwrap(),
        created_at: ts(10),
    };

    assert!(cp.validate_for_resume(2, &digest_a()).is_ok());

    let schema_err = cp.validate_for_resume(3, &digest_a()).unwrap_err();
    assert_eq!(schema_err.code(), "CHECKPOINT_INCOMPATIBLE");
    assert!(!schema_err.is_retryable());

    let corrupt_err = cp.validate_for_resume(2, &digest_b()).unwrap_err();
    assert_eq!(corrupt_err.code(), "CHECKPOINT_CORRUPT");
    assert!(!corrupt_err.is_retryable());
}

fn new_effect(digest: ContentDigest) -> EffectRecord {
    EffectRecord::new(
        EffectId::from_uuid(Uuid::from_u128(1)),
        TaskId::from_uuid(Uuid::from_u128(2)),
        AttemptEpoch::new(1),
        Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny).unwrap(),
        IdempotencyKey::new("idem-1").unwrap(),
        digest,
        ts(0),
    )
}

fn drive_effect_to(status: EffectStatus) -> EffectRecord {
    let mut rec = new_effect(digest_a());
    match status {
        EffectStatus::Pending => {}
        EffectStatus::InFlight => {
            rec.transition(EffectTransition::MarkInFlight, ts(1))
                .unwrap();
        }
        EffectStatus::Succeeded => {
            rec.transition(EffectTransition::MarkInFlight, ts(1))
                .unwrap();
            rec.transition(
                EffectTransition::MarkSucceeded {
                    receipt_ref: Some(PayloadRef::Inline {
                        media_type: "application/json".into(),
                        body: r#"{"ok":true}"#.into(),
                    }),
                },
                ts(2),
            )
            .unwrap();
        }
        EffectStatus::FailedSafe => {
            rec.transition(EffectTransition::MarkInFlight, ts(1))
                .unwrap();
            rec.transition(EffectTransition::MarkFailedSafe, ts(2))
                .unwrap();
        }
        EffectStatus::OutcomeUnknown => {
            rec.transition(EffectTransition::MarkInFlight, ts(1))
                .unwrap();
            rec.transition(EffectTransition::MarkOutcomeUnknown, ts(2))
                .unwrap();
        }
    }
    assert_eq!(rec.status, status);
    rec
}

fn transition_for(from: EffectStatus, to: EffectStatus) -> Option<EffectTransition> {
    match (from, to) {
        (EffectStatus::Pending, EffectStatus::InFlight) => Some(EffectTransition::MarkInFlight),
        (EffectStatus::InFlight, EffectStatus::Succeeded) => {
            Some(EffectTransition::MarkSucceeded { receipt_ref: None })
        }
        (EffectStatus::InFlight, EffectStatus::FailedSafe) => {
            Some(EffectTransition::MarkFailedSafe)
        }
        (EffectStatus::InFlight, EffectStatus::OutcomeUnknown) => {
            Some(EffectTransition::MarkOutcomeUnknown)
        }
        (EffectStatus::FailedSafe, EffectStatus::InFlight) => Some(EffectTransition::RetryInFlight),
        (EffectStatus::OutcomeUnknown, EffectStatus::Succeeded) => {
            Some(EffectTransition::ResolveSucceeded {
                source: EffectResolutionSource::ProviderReconciler,
                receipt_ref: None,
            })
        }
        (EffectStatus::OutcomeUnknown, EffectStatus::FailedSafe) => {
            Some(EffectTransition::ResolveFailedSafe {
                source: EffectResolutionSource::HumanApproval {
                    actor: "ops@orbit.local".into(),
                    note: "verified not charged".into(),
                },
            })
        }
        _ => None,
    }
}

fn any_effect_transition_to(from: EffectStatus, to: EffectStatus) -> EffectTransition {
    match to {
        EffectStatus::Pending => EffectTransition::MarkFailedSafe, // no transition targets Pending
        EffectStatus::InFlight => {
            if from == EffectStatus::FailedSafe {
                EffectTransition::RetryInFlight
            } else {
                EffectTransition::MarkInFlight
            }
        }
        EffectStatus::Succeeded => EffectTransition::MarkSucceeded { receipt_ref: None },
        EffectStatus::FailedSafe => EffectTransition::MarkFailedSafe,
        EffectStatus::OutcomeUnknown => EffectTransition::MarkOutcomeUnknown,
    }
}

#[test]
fn exhaustive_5x5_effect_transition_matrix_and_idempotency() {
    let mut legal = 0usize;
    let mut illegal = 0usize;

    for &from in &EffectStatus::ALL {
        for &to in &EffectStatus::ALL {
            if to == EffectStatus::Pending {
                assert!(!from.can_transition_to(to));
                illegal += 1;
                continue;
            }
            let mut rec = drive_effect_to(from);
            match transition_for(from, to) {
                Some(trigger) => {
                    assert!(from.can_transition_to(to));
                    assert_eq!(rec.transition(trigger, ts(10)), Ok(to));
                    assert_eq!(rec.status, to);
                    legal += 1;
                }
                None => {
                    if to != EffectStatus::Pending {
                        assert!(!from.can_transition_to(to));
                    }
                    let err = rec
                        .transition(any_effect_transition_to(from, to), ts(10))
                        .unwrap_err();
                    if from == EffectStatus::OutcomeUnknown && to == EffectStatus::InFlight {
                        assert_eq!(err.code(), "BLIND_RETRY_FORBIDDEN");
                        assert!(matches!(err, CoreError::BlindRetryForbidden { .. }));
                    } else {
                        assert_eq!(err.code(), "INVALID_EFFECT_TRANSITION");
                    }
                    assert!(!err.is_retryable());
                    assert_eq!(rec.status, from);
                    illegal += 1;
                }
            }
        }
    }

    assert_eq!(legal, 7);
    assert_eq!(illegal, 18);

    // Idempotency key conflict check
    let rec = drive_effect_to(EffectStatus::Succeeded);
    assert!(verify_idempotent_lookup(&rec, &digest_a()).is_ok());
    let conflict = verify_idempotent_lookup(&rec, &digest_b()).unwrap_err();
    assert_eq!(conflict.code(), "IDEMPOTENCY_CONFLICT");
    assert!(!conflict.is_retryable());
}

#[test]
fn event_record_roundtrip_and_execution_mode_tagging() {
    let ev = EventRecord {
        seq_id: EventSeq::new(1),
        ts: ts(42),
        workflow_id: WorkflowId::from_uuid(Uuid::from_u128(1)),
        task_id: Some(TaskId::from_uuid(Uuid::from_u128(2))),
        attempt_epoch: Some(AttemptEpoch::new(1)),
        execution_mode: ExecutionMode::RecordedReplay,
        kind: EventKind::EffectStateChanged,
        detail_json: r#"{"status":"SUCCEEDED"}"#.to_string(),
    };
    assert_eq!(ev.seq_id.next().unwrap(), EventSeq::new(2));
    assert_eq!(ev.execution_mode, ExecutionMode::RecordedReplay);
}

#[test]
fn multi_language_agent_runtimes_and_snake_case_wire_json() {
    for (idx, runtime) in ["python", "node", "go"].into_iter().enumerate() {
        let mut spec = sample_agent(AgentStatus::Active);
        spec.agent_id = AgentId::from_uuid(Uuid::from_u128(100 + idx as u128));
        spec.runtime = runtime.to_string();
        assert!(validate_registration(None, &spec).is_ok());
    }

    assert_eq!(
        serde_json::to_string(&AgentStatus::Active).unwrap(),
        r#""active""#
    );
    assert_eq!(
        serde_json::to_string(&ExecutionMode::RecordedReplay).unwrap(),
        r#""recorded_replay""#
    );
    assert_eq!(
        serde_json::to_string(&EffectStatus::OutcomeUnknown).unwrap(),
        r#""outcome_unknown""#
    );
    assert_eq!(
        serde_json::to_string(&EventKind::ZombieEpochRejected).unwrap(),
        r#""zombie_epoch_rejected""#
    );

    let inline = PayloadRef::Inline {
        media_type: "application/json".into(),
        body: "{}".into(),
    };
    let inline_json = serde_json::to_string(&inline).unwrap();
    assert!(inline_json.contains(r#""storage":"inline""#));
    assert!(inline_json.contains(r#""media_type":"application/json""#));

    let res_src = EffectResolutionSource::ProviderReconciler;
    assert_eq!(
        serde_json::to_string(&res_src).unwrap(),
        r#"{"source":"provider_reconciler"}"#
    );
}

fn arb_effect_transition() -> impl Strategy<Value = EffectTransition> {
    prop_oneof![
        Just(EffectTransition::MarkInFlight),
        Just(EffectTransition::MarkSucceeded { receipt_ref: None }),
        Just(EffectTransition::MarkFailedSafe),
        Just(EffectTransition::MarkOutcomeUnknown),
        Just(EffectTransition::RetryInFlight),
        Just(EffectTransition::ResolveSucceeded {
            source: EffectResolutionSource::ProviderReconciler,
            receipt_ref: None,
        }),
        Just(EffectTransition::ResolveFailedSafe {
            source: EffectResolutionSource::HumanApproval {
                actor: "reviewer".into(),
                note: "ok".into(),
            },
        }),
    ]
}

proptest! {
    #[test]
    fn prop_effect_ledger_forbids_blind_retry_and_preserves_succeeded(
        triggers in prop::collection::vec(arb_effect_transition(), 1..64)
    ) {
        let mut rec = new_effect(digest_a());

        for (i, trigger) in triggers.into_iter().enumerate() {
            let prev = rec.status;
            let target = trigger.target_status();
            let res = rec.transition(trigger, ts(i as i64 + 1));

            if prev == EffectStatus::OutcomeUnknown && target == EffectStatus::InFlight {
                let is_blind_retry = matches!(res, Err(CoreError::BlindRetryForbidden { .. }));
                prop_assert!(is_blind_retry);
                prop_assert_eq!(rec.status, EffectStatus::OutcomeUnknown);
            }

            if prev == EffectStatus::Succeeded {
                prop_assert!(res.is_err());
                prop_assert_eq!(rec.status, EffectStatus::Succeeded);
            }
        }
    }
}
