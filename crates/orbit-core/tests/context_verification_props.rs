//! Unit & property-based tests for `orbit-core` Context Builder and Verification Engine (`CAP-012` Step 4.3).

use orbit_core::{
    assemble_context_bundle, decide_verification_verdict, evaluate_deterministic_check,
    BlackboardCandidate, ContextBudgetConfig, ContextBundleId, ContextSourceItem, StateScope,
    TaintState, TaskId, UpstreamCandidate, VerificationCheckSpec, VerificationFailureAction,
    VerificationPolicy, VerificationVerdict, WorkflowId,
};
use proptest::prelude::*;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

#[test]
fn context_builder_strips_history_offloads_oversized_propagates_taint_and_is_deterministic() {
    let now = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();
    let wf = WorkflowId::from_uuid(Uuid::from_u128(1));
    let t_src = TaskId::from_uuid(Uuid::from_u128(2));
    let t_dst = TaskId::from_uuid(Uuid::from_u128(3));

    let big_body = "x".repeat(4096);
    let upstream = vec![UpstreamCandidate {
        node_key: "research".to_string(),
        task_id: t_src,
        source_model_id: Some("model-a".to_string()),
        output_json: json!({
            "summary": big_body,
            "messages": [{"role": "user", "content": "huge raw transcript"}],
            "raw_history": ["turn1", "turn2"]
        }),
        taint: TaintState::Tainted {
            sources: vec!["web_scraper".to_string()],
        },
        offloaded_artifact: None,
    }];
    let blackboard = vec![BlackboardCandidate {
        scope_kind: StateScope::Workflow,
        scope_id: wf.as_uuid().to_string(),
        key: "notes".to_string(),
        version: 2,
        value_json: json!({ "key_point": "concise fact" }),
        taint: TaintState::Clean,
        offloaded_artifact: None,
    }];

    let cfg = ContextBudgetConfig {
        max_inline_bytes: 1024,
        max_upstream_summary_bytes: 512,
        max_blackboard_entries: 16,
        include_artifact_refs: true,
    };

    let b1 = assemble_context_bundle(
        ContextBundleId::from_uuid(Uuid::from_u128(10)),
        wf,
        t_dst,
        Some("model-b".to_string()),
        upstream.clone(),
        blackboard.clone(),
        vec![],
        &cfg,
        now,
    )
    .unwrap();

    let b2 = assemble_context_bundle(
        ContextBundleId::from_uuid(Uuid::from_u128(11)),
        wf,
        t_dst,
        Some("model-b".to_string()),
        upstream,
        blackboard,
        vec![],
        &cfg,
        now + time::Duration::seconds(60),
    )
    .unwrap();

    assert!(b1.total_inline_bytes <= cfg.max_inline_bytes);
    assert!(b1.omitted_raw_history_bytes > 4096);
    assert!(b1.merged_taint.is_tainted());
    assert_eq!(b1.context_digest, b2.context_digest);
    assert!(b1.items.iter().any(|it| matches!(
        it,
        ContextSourceItem::ArtifactHandle { uri, .. } if uri.starts_with("orbit://artifact/")
    )));
}

#[test]
fn oversized_payload_keeps_bounded_excerpt_and_offloads_full_artifact() {
    let now = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();
    let wf = WorkflowId::from_uuid(Uuid::from_u128(20));
    let t_src = TaskId::from_uuid(Uuid::from_u128(21));
    let t_dst = TaskId::from_uuid(Uuid::from_u128(22));

    let large_summary = format!("INVARIANTS:double_entry,idempotency {}", "Z".repeat(20_000));
    let upstream = vec![UpstreamCandidate {
        node_key: "research".to_string(),
        task_id: t_src,
        source_model_id: Some("model-a".to_string()),
        output_json: json!({
            "summary": large_summary,
            "raw_history": vec!["turn".repeat(500); 8]
        }),
        taint: TaintState::Tainted {
            sources: vec!["external_doc".to_string()],
        },
        offloaded_artifact: None,
    }];
    let blackboard = vec![BlackboardCandidate {
        scope_kind: StateScope::Workflow,
        scope_id: wf.as_uuid().to_string(),
        key: "research_dossier".to_string(),
        version: 1,
        value_json: json!({
            "summary": format!("DOSSIER_FACT:integer_minor_units {}", "D".repeat(18_000)),
            "raw_history": vec!["old_turn".repeat(400); 6]
        }),
        taint: TaintState::Clean,
        offloaded_artifact: None,
    }];
    let cfg = ContextBudgetConfig {
        max_inline_bytes: 4096,
        max_upstream_summary_bytes: 1536,
        max_blackboard_entries: 16,
        include_artifact_refs: true,
    };

    let bundle = assemble_context_bundle(
        ContextBundleId::from_uuid(Uuid::from_u128(23)),
        wf,
        t_dst,
        Some("model-b".to_string()),
        upstream,
        blackboard,
        vec![],
        &cfg,
        now,
    )
    .unwrap();

    assert!(bundle.omitted_raw_history_bytes > 16_384);
    assert!(bundle.total_inline_bytes > 0);
    assert!(bundle.total_inline_bytes <= cfg.max_inline_bytes);
    assert!(bundle.merged_taint.is_tainted());
    assert!(bundle.items.iter().any(|it| matches!(
        it,
        ContextSourceItem::UpstreamSummary {
            summary_json,
            truncated: true,
            artifact_ref: Some(_),
            ..
        } if summary_json.get("excerpt").and_then(|v| v.as_str()).is_some_and(|s| s.contains("INVARIANTS:double_entry"))
    )));
    assert!(bundle.items.iter().any(|it| matches!(
        it,
        ContextSourceItem::BlackboardSnippet {
            value_preview,
            artifact_ref: Some(_),
            ..
        } if value_preview.get("excerpt").and_then(|v| v.as_str()).is_some_and(|s| s.contains("DOSSIER_FACT:integer_minor_units"))
    )));
}

#[test]
fn deterministic_verification_checks_and_inv05_verdict_escalation() {
    let policy = VerificationPolicy {
        checks: vec![
            VerificationCheckSpec::JsonSchema {
                schema: json!({
                    "type": "object",
                    "required": ["status", "score"],
                    "properties": {
                        "status": { "type": "string" },
                        "score": { "type": "number" }
                    }
                }),
            },
            VerificationCheckSpec::RequiredKeywords {
                must_contain: vec!["verified".to_string()],
                must_not_contain: vec!["password".to_string()],
                case_sensitive: false,
            },
            VerificationCheckSpec::NumericRange {
                json_pointer: "/score".to_string(),
                min: Some(0.5),
                max: Some(1.0),
            },
        ],
        on_failure: VerificationFailureAction::TriggerReplan,
        max_remediations: 1,
    };

    let passing = json!({ "status": "VERIFIED", "score": 0.92 });
    let pass_outcomes: Vec<_> = policy
        .checks
        .iter()
        .enumerate()
        .map(|(i, c)| evaluate_deterministic_check(i, c, &passing))
        .collect();
    assert!(pass_outcomes.iter().all(|o| o.passed));
    assert_eq!(
        decide_verification_verdict(&pass_outcomes, &policy, 0, false),
        VerificationVerdict::Passed
    );

    let failing = json!({ "status": "VERIFIED", "score": 0.2 });
    let fail_outcomes: Vec<_> = policy
        .checks
        .iter()
        .enumerate()
        .map(|(i, c)| evaluate_deterministic_check(i, c, &failing))
        .collect();
    assert!(!fail_outcomes[2].passed);
    assert_eq!(
        decide_verification_verdict(&fail_outcomes, &policy, 0, false),
        VerificationVerdict::RemediateReplan
    );
    // Exhausted max_remediations -> Failed
    assert_eq!(
        decide_verification_verdict(&fail_outcomes, &policy, 1, false),
        VerificationVerdict::Failed
    );
    // INV-05: OUTCOME_UNKNOWN effect forces EscalatedForHuman even under TriggerReplan
    assert_eq!(
        decide_verification_verdict(&fail_outcomes, &policy, 0, true),
        VerificationVerdict::EscalatedForHuman
    );
}

proptest! {
    #[test]
    fn prop_context_bundle_never_exceeds_inline_budget_and_preserves_taint(
        payload_len in 1usize..6000,
        max_inline in 256usize..4096,
        tainted in any::<bool>(),
    ) {
        let now = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();
        let cfg = ContextBudgetConfig {
            max_inline_bytes: max_inline,
            max_upstream_summary_bytes: max_inline / 2,
            max_blackboard_entries: 8,
            include_artifact_refs: true,
        };
        let taint = if tainted {
            TaintState::Tainted { sources: vec!["ext".to_string()] }
        } else {
            TaintState::Clean
        };
        let bundle = assemble_context_bundle(
            ContextBundleId::from_uuid(Uuid::from_u128(1)),
            WorkflowId::from_uuid(Uuid::from_u128(2)),
            TaskId::from_uuid(Uuid::from_u128(3)),
            None,
            vec![UpstreamCandidate {
                node_key: "u1".to_string(),
                task_id: TaskId::from_uuid(Uuid::from_u128(4)),
                source_model_id: None,
                output_json: json!({ "data": "a".repeat(payload_len) }),
                taint,
                offloaded_artifact: None,
            }],
            vec![],
            vec![],
            &cfg,
            now,
        ).unwrap();

        prop_assert!(bundle.total_inline_bytes <= max_inline);
        prop_assert_eq!(bundle.merged_taint.is_tainted(), tainted);
    }
}
