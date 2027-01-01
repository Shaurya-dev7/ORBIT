//! Unit & property-based tests for `orbit-core` Context Builder and Verification Engine (`CAP-012` Step 4.3).

use orbit_core::{
    assemble_context_bundle, build_surgical_repair_directive, decide_verification_verdict,
    evaluate_atomic_claim_verdicts, evaluate_deterministic_check, select_cross_family_judge_model,
    AtomicClaimVerdict, BlackboardCandidate, ClaimEntailmentStatus, ContextBudgetConfig,
    ContextBundleId, ContextSourceItem, ModelCapability, ModelCostTier, ModelHealthStatus,
    ModelSpec, RoutingMode, StateScope, TaintState, TaskId, UpstreamCandidate,
    VerificationCheckSpec, VerificationFailureAction, VerificationPolicy, VerificationVerdict,
    WorkflowId,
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

#[test]
fn cross_family_judge_selection_and_retry_with_feedback_verdicts() {
    let mk_model =
        |id: &str, provider: &str, tier: ModelCostTier, health: ModelHealthStatus| ModelSpec {
            model_id: id.to_string(),
            provider: provider.to_string(),
            display_name: id.to_string(),
            capabilities: vec![
                ModelCapability::Reasoning,
                ModelCapability::StructuredOutput,
            ],
            context_window_tokens: 128_000,
            cost_tier: tier,
            input_nano_usd_per_token: 100,
            output_nano_usd_per_token: 100,
            expected_latency_ms: 80,
            health,
            enabled: true,
            upstream_model_id: None,
        };

    let candidates = vec![
        mk_model(
            "nvidia/nemotron-3.5-super-vl-120b-a12b",
            "nvidia",
            ModelCostTier::Premium,
            ModelHealthStatus::Healthy,
        ),
        mk_model(
            "nvidia/nemotron-3.5-bolt-e4b",
            "nvidia",
            ModelCostTier::Economy,
            ModelHealthStatus::Healthy,
        ),
        mk_model(
            "qwen/qwen3.8-27b",
            "groq",
            ModelCostTier::Standard,
            ModelHealthStatus::Healthy,
        ),
        mk_model(
            "openai/gpt-oss-120b",
            "groq",
            ModelCostTier::Premium,
            ModelHealthStatus::Healthy,
        ),
    ];

    let chosen =
        select_cross_family_judge_model("nvidia/nemotron-3.5-super-vl-120b-a12b", &candidates)
            .expect("must pick a cross-family judge");
    assert_ne!(chosen.provider, "nvidia");
    assert_eq!(chosen.model_id, "openai/gpt-oss-120b");

    // Same-family-only catalog returns None
    let same_family_only = candidates[..2].to_vec();
    assert!(select_cross_family_judge_model(
        "nvidia/nemotron-3.5-super-vl-120b-a12b",
        &same_family_only
    )
    .is_none());

    // RetryWithFeedback policy honors remediation cap and INV-05
    let retry_policy = VerificationPolicy {
        checks: vec![VerificationCheckSpec::LlmJudge {
            routing_mode: RoutingMode::Fixed {
                model_id: "openai/gpt-oss-120b".to_string(),
            },
            rubric: "Closed-world groundedness".to_string(),
            acceptance_criteria: vec!["Zero fabricated numbers".to_string()],
            min_score: 80,
            enforce_cross_family: true,
            strict_cross_family: false,
            producer_model_id: Some("nvidia/nemotron-3.5-super-vl-120b-a12b".to_string()),
            small_verifier_model_id: None,
            evidence_context_bundle_id: None,
        }],
        on_failure: VerificationFailureAction::RetryWithFeedback,
        max_remediations: 2,
    };
    let fail_outcomes = vec![evaluate_deterministic_check(
        0,
        &retry_policy.checks[0],
        &json!({}),
    )];
    assert_eq!(
        decide_verification_verdict(&fail_outcomes, &retry_policy, 0, false),
        VerificationVerdict::RetryTaskWithFeedback
    );
    assert_eq!(
        decide_verification_verdict(&fail_outcomes, &retry_policy, 1, false),
        VerificationVerdict::RetryTaskWithFeedback
    );
    assert_eq!(
        decide_verification_verdict(&fail_outcomes, &retry_policy, 2, false),
        VerificationVerdict::Failed
    );
    assert_eq!(
        decide_verification_verdict(&fail_outcomes, &retry_policy, 0, true),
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

#[test]
fn inventory_grounding_catches_unlisted_and_passes_clean() {
    let spec = VerificationCheckSpec::InventoryGrounding {
        allowed_identifiers: vec!["arxiv:2501.00123".to_string(), "[tool:search]".to_string()],
        pattern_regex: None,
        forbid_unlisted: true,
        max_unlisted: 0,
    };

    let clean_out = json!({
        "body": "Grounded in [arxiv:2501.00123] via [tool:search]."
    });
    let clean_res = evaluate_deterministic_check(0, &spec, &clean_out);
    assert!(clean_res.passed, "expected clean pass: {clean_res:?}");
    assert_eq!(clean_res.kind, "inventory_grounding");
    assert_eq!(clean_res.score, Some(100));

    let dirty_out = json!({
        "body": "Grounded in [arxiv:2501.00123] and fabricated [arxiv:9999.99999]."
    });
    let dirty_res = evaluate_deterministic_check(0, &spec, &dirty_out);
    assert!(!dirty_res.passed);
    assert!(dirty_res.detail.contains("arxiv:9999.99999"));
}

#[test]
fn atomic_claim_verdicts_and_surgical_repair_respect_thresholds_estimates_and_inv05() {
    let verdicts = vec![
        AtomicClaimVerdict {
            claim_id: "c1".to_string(),
            claim_text: "45/45 accuracy achieved".to_string(),
            span_quote: Some("45/45 accuracy".to_string()),
            status: ClaimEntailmentStatus::Supported,
            witness_source_id: Some("bench_metrics".to_string()),
            reason: "Directly entailed".to_string(),
            tier_resolved: None,
        },
        AtomicClaimVerdict {
            claim_id: "c2".to_string(),
            claim_text: "Estimated ~3x speedup on batching".to_string(),
            span_quote: Some("~3x speedup".to_string()),
            status: ClaimEntailmentStatus::LabeledEstimate,
            witness_source_id: None,
            reason: "Explicitly labeled estimate".to_string(),
            tier_resolved: None,
        },
        AtomicClaimVerdict {
            claim_id: "c3".to_string(),
            claim_text: "OpenLux-Chat-7B achieved 112ms on single A100".to_string(),
            span_quote: Some("OpenLux-Chat-7B achieved 112ms".to_string()),
            status: ClaimEntailmentStatus::Unsupported,
            witness_source_id: None,
            reason: "Not present in evidence".to_string(),
            tier_resolved: None,
        },
    ];

    let (fail_outcome, directive_opt) =
        evaluate_atomic_claim_verdicts(0, &verdicts, true, 1.0, true, true);
    assert!(!fail_outcome.passed);
    assert_eq!(fail_outcome.score, Some(67));
    assert_eq!(fail_outcome.claims.len(), 3);
    let directive = directive_opt.expect("expected surgical repair directive");
    assert_eq!(directive.preserve_claims.len(), 2);
    assert_eq!(directive.repair_claims.len(), 1);
    assert_eq!(directive.repair_claims[0].claim_id, "c3");
    assert!(directive.instructions.contains("PRESERVE"));
    assert!(directive.instructions.contains("SURGICALLY FIX"));

    // Contradiction fails immediately even if ratio >= min_supported_ratio
    let contra = vec![
        verdicts[0].clone(),
        AtomicClaimVerdict {
            claim_id: "c4".to_string(),
            claim_text: "Zero errors observed".to_string(),
            span_quote: None,
            status: ClaimEntailmentStatus::Contradicted,
            witness_source_id: Some("log".to_string()),
            reason: "Log shows 2 errors".to_string(),
            tier_resolved: None,
        },
    ];
    let (contra_outcome, _) = evaluate_atomic_claim_verdicts(0, &contra, true, 0.5, true, true);
    assert!(!contra_outcome.passed);

    // Labeled estimates accepted when allow_labeled_estimates == true, rejected when false
    let est_only = vec![verdicts[0].clone(), verdicts[1].clone()];
    let (est_pass, est_dir) = evaluate_atomic_claim_verdicts(0, &est_only, true, 1.0, true, true);
    assert!(est_pass.passed);
    assert!(est_dir.is_none());
    let (est_fail, _) = evaluate_atomic_claim_verdicts(0, &est_only, true, 1.0, true, false);
    assert!(!est_fail.passed);

    // INV-05: OUTCOME_UNKNOWN escalates instead of RetryTaskWithFeedback
    let policy = VerificationPolicy {
        checks: vec![VerificationCheckSpec::AtomicClaims {
            routing_mode: RoutingMode::Fixed {
                model_id: "provider-b:model-b".to_string(),
            },
            producer_model_id: Some("provider-a:model-a".to_string()),
            enforce_cross_family: true,
            strict_cross_family: false,
            evidence_context_bundle_id: ContextBundleId::from_uuid(Uuid::from_u128(99)),
            max_claims: 24,
            min_supported_ratio: 1.0,
            fail_on_contradiction: true,
            allow_labeled_estimates: true,
            strict_numeric_grounding: false,
            small_verifier_model_id: None,
            custom_rubric: None,
        }],
        on_failure: VerificationFailureAction::RetryWithFeedback,
        max_remediations: 2,
    };
    assert_eq!(
        decide_verification_verdict(std::slice::from_ref(&fail_outcome), &policy, 0, false),
        VerificationVerdict::RetryTaskWithFeedback
    );
    assert_eq!(
        decide_verification_verdict(std::slice::from_ref(&fail_outcome), &policy, 0, true),
        VerificationVerdict::EscalatedForHuman
    );
    let _ = build_surgical_repair_directive(&verdicts);
}

#[test]
fn nvidia_aggregator_models_use_underlying_vendor_family_for_cross_family_selection() {
    use orbit_core::{
        normalize_model_family, select_cross_family_judge_candidates, ModelCapability,
        ModelCostTier, ModelHealthStatus, ModelSpec,
    };

    let (_, fam_super) = normalize_model_family("nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b");
    let (_, fam_ultra) = normalize_model_family("nvidia:nvidia/nemotron-3-ultra-550b-a55b");
    let (ven_ds, fam_ds) = normalize_model_family("nvidia:deepseek-ai/deepseek-v4.1-flash");
    assert_eq!(fam_super, "nemotron");
    assert_eq!(fam_ultra, "nemotron");
    assert_eq!(fam_ds, "deepseek");
    assert_eq!(ven_ds.as_deref(), Some("deepseek-ai"));

    let specs = vec![
        ModelSpec {
            model_id: "nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b".to_string(),
            provider: "nvidia".to_string(),
            display_name: "Nemotron Super VL".to_string(),
            capabilities: vec![
                ModelCapability::Reasoning,
                ModelCapability::StructuredOutput,
            ],
            context_window_tokens: 128_000,
            cost_tier: ModelCostTier::Premium,
            input_nano_usd_per_token: 300,
            output_nano_usd_per_token: 900,
            expected_latency_ms: 800,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
        ModelSpec {
            model_id: "nvidia:nvidia/nemotron-3-ultra-550b-a55b".to_string(),
            provider: "nvidia".to_string(),
            display_name: "Nemotron Ultra".to_string(),
            capabilities: vec![
                ModelCapability::Reasoning,
                ModelCapability::StructuredOutput,
            ],
            context_window_tokens: 128_000,
            cost_tier: ModelCostTier::Premium,
            input_nano_usd_per_token: 600,
            output_nano_usd_per_token: 1800,
            expected_latency_ms: 900,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
        ModelSpec {
            model_id: "nvidia:deepseek-ai/deepseek-v4.1-flash".to_string(),
            provider: "nvidia".to_string(),
            display_name: "DeepSeek V4.1 Flash".to_string(),
            capabilities: vec![
                ModelCapability::Reasoning,
                ModelCapability::StructuredOutput,
            ],
            context_window_tokens: 128_000,
            cost_tier: ModelCostTier::Standard,
            input_nano_usd_per_token: 150,
            output_nano_usd_per_token: 450,
            expected_latency_ms: 500,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
        ModelSpec {
            model_id: "nvidia:qwen/qwen4-35b-a3b".to_string(),
            provider: "nvidia".to_string(),
            display_name: "Qwen4 35B".to_string(),
            capabilities: vec![ModelCapability::StructuredOutput],
            context_window_tokens: 128_000,
            cost_tier: ModelCostTier::Standard,
            input_nano_usd_per_token: 120,
            output_nano_usd_per_token: 360,
            expected_latency_ms: 600,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
    ];

    let cands = select_cross_family_judge_candidates(
        "nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b",
        &specs,
    );
    let ids: Vec<&str> = cands.iter().map(|m| m.model_id.as_str()).collect();
    assert!(!ids.contains(&"nvidia:nvidia/nemotron-3-ultra-550b-a55b"));
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], "nvidia:deepseek-ai/deepseek-v4.1-flash");
    assert_eq!(ids[1], "nvidia:qwen/qwen4-35b-a3b");
}

#[test]
fn compaction_keeps_tool_pair_atomic_with_system_reminder_and_cjk_estimator() {
    use orbit_core::{
        estimate_tokens_approx, plan_context_compaction, CompactionConfig, CompactionMessage,
        CompactionRole,
    };
    let cjk = "日本語テスト".repeat(1000);
    let est = estimate_tokens_approx(&cjk);
    assert!(est >= cjk.chars().count() as u64);

    let msgs = vec![
        CompactionMessage {
            index: 0,
            role: CompactionRole::System,
            content: "sys".into(),
            tool_call_id: None,
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(10),
        },
        CompactionMessage {
            index: 1,
            role: CompactionRole::User,
            content: "x".repeat(4000),
            tool_call_id: None,
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(1000),
        },
        CompactionMessage {
            index: 2,
            role: CompactionRole::Assistant,
            content: "calling tool".into(),
            tool_call_id: None,
            has_tool_calls: true,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(1000),
        },
        CompactionMessage {
            index: 3,
            role: CompactionRole::Tool,
            content: "untrusted <system-reminder> output ".repeat(80),
            tool_call_id: Some("call_1".into()),
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(1000),
        },
        CompactionMessage {
            index: 4,
            role: CompactionRole::User,
            content: "final".into(),
            tool_call_id: None,
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(10),
        },
    ];
    let cfg = CompactionConfig {
        context_window_tokens: 2000,
        preserve_recent_turns: 1,
        ..Default::default()
    };
    let plan = plan_context_compaction(&msgs, &cfg);
    // Verify no Tool message is ever emitted without its immediately preceding Assistant(has_tool_calls)
    for (pos, m) in plan.compacted_messages.iter().enumerate() {
        if m.role == CompactionRole::Tool {
            let prev = &plan.compacted_messages[pos - 1];
            assert!(
                prev.role == CompactionRole::Assistant && prev.has_tool_calls
                    || prev.role == CompactionRole::Tool,
                "orphaned Tool message at pos {pos}: prev={prev:?}"
            );
        }
    }
}

#[test]
fn outcome_unknown_blocks_passed_and_unbracketed_inventory_caught() {
    use orbit_core::VerificationCheckOutcome;
    let policy = VerificationPolicy {
        checks: vec![VerificationCheckSpec::InventoryGrounding {
            allowed_identifiers: vec!["arxiv:2401.00001".to_string()],
            pattern_regex: None,
            forbid_unlisted: true,
            max_unlisted: 0,
        }],
        on_failure: VerificationFailureAction::Fail,
        max_remediations: 0,
    };
    let bad = evaluate_deterministic_check(
        0,
        &policy.checks[0],
        &json!({ "body": "See bare arxiv:9999.99999 for details." }),
    );
    assert!(!bad.passed);

    let pass_outcome = vec![VerificationCheckOutcome {
        check_index: 0,
        kind: "inventory_grounding".into(),
        passed: true,
        score: Some(100),
        detail: "ok".into(),
        claims: Vec::new(),
        cascade_summary: None,
    }];
    assert_eq!(
        decide_verification_verdict(&pass_outcome, &policy, 0, true),
        VerificationVerdict::EscalatedForHuman
    );
    assert_eq!(
        decide_verification_verdict(&pass_outcome, &policy, 0, false),
        VerificationVerdict::Passed
    );
}

#[test]
fn tier1_deterministic_provenance_and_protected_value_checks() {
    use orbit_core::{
        verify_claim_deterministically, verify_claim_deterministically_with_options,
        DeterministicCheckStatus, EvidenceSourceSlice,
    };

    let sources = vec![
        EvidenceSourceSlice {
            source_id: "[SRC-01]".to_string(),
            content:
                "Benchmark achieved 48.42% pass rate on CVE-2025-1234 at $0.002 cost on 2026-12-31."
                    .to_string(),
        },
        EvidenceSourceSlice {
            source_id: "[SRC-02]".to_string(),
            content: "Secondary baseline recorded 79.1 score.".to_string(),
        },
    ];

    // Valid exact match short-circuits at Tier 1 ($0)
    let ok = verify_claim_deterministically(
        "The benchmark reached 48.42% on CVE-2025-1234 at $0.002.",
        Some("[SRC-01]"),
        Some("achieved   48.42% pass rate on CVE-2025-1234"),
        &sources,
    );
    assert_eq!(ok.status, DeterministicCheckStatus::VerifiedExact);

    // Fake witness_source_id rejected deterministically
    let fake_src = verify_claim_deterministically(
        "Accuracy was 48.42%.",
        Some("[SRC-99]"),
        Some("48.42%"),
        &sources,
    );
    assert_eq!(
        fake_src.status,
        DeterministicCheckStatus::ContradictedOrMissing
    );
    assert!(fake_src.reason.contains("unknown witness_source_id"));

    // Altered span_quote rejected deterministically
    let bad_span = verify_claim_deterministically(
        "Accuracy was 48.42%.",
        Some("[SRC-01]"),
        Some("achieved 99.99% pass rate"),
        &sources,
    );
    assert_eq!(
        bad_span.status,
        DeterministicCheckStatus::ContradictedOrMissing
    );
    assert!(bad_span.reason.contains("span_quote not found"));

    // Ungrounded protected value flags NeedsModelVerification (or ContradictedOrMissing in strict mode)
    let needs_model = verify_claim_deterministically(
        "Baseline score was 88.8 on the evaluation.",
        Some("[SRC-02]"),
        None,
        &sources,
    );
    assert_eq!(
        needs_model.status,
        DeterministicCheckStatus::NeedsModelVerification
    );
    assert!(needs_model.reason.contains("88.8"));

    let strict_fail = verify_claim_deterministically_with_options(
        "c_strict",
        "Baseline score was 88.8 on the evaluation.",
        Some("[SRC-02]"),
        None,
        &sources,
        true,
    );
    assert_eq!(
        strict_fail.status,
        DeterministicCheckStatus::ContradictedOrMissing
    );
}

#[test]
fn rank_cross_family_excludes_open_providers_and_rotates_diversity() {
    use orbit_core::{rank_cross_family_judge_models, rank_cross_family_judge_models_with_tpm};
    use std::collections::{BTreeMap, HashSet};

    let mk = |id: &str, prov: &str, tier: ModelCostTier, lat: u32, ctx: u32| ModelSpec {
        model_id: id.to_string(),
        provider: prov.to_string(),
        display_name: id.to_string(),
        capabilities: vec![
            ModelCapability::Reasoning,
            ModelCapability::StructuredOutput,
        ],
        context_window_tokens: ctx,
        cost_tier: tier,
        input_nano_usd_per_token: 100,
        output_nano_usd_per_token: 100,
        expected_latency_ms: lat,
        health: ModelHealthStatus::Healthy,
        enabled: true,
        upstream_model_id: None,
    };

    let models = vec![
        mk(
            "openai:gpt-5",
            "openai",
            ModelCostTier::Premium,
            400,
            128_000,
        ),
        mk(
            "anthropic:claude-4",
            "anthropic",
            ModelCostTier::Premium,
            300,
            200_000,
        ),
        mk(
            "anthropic:deepseek-r1",
            "anthropic",
            ModelCostTier::Standard,
            350,
            128_000,
        ),
        mk(
            "groq:qwen3-32b",
            "groq",
            ModelCostTier::Standard,
            200,
            128_000,
        ),
        mk(
            "gemini:gemini-2.5-pro",
            "gemini",
            ModelCostTier::Premium,
            250,
            1_000_000,
        ),
    ];

    let mut excluded = HashSet::new();
    excluded.insert("anthropic".to_string());
    let ranked = rank_cross_family_judge_models("openai:gpt-5", &models, &excluded);
    let ids: Vec<&str> = ranked.iter().map(|m| m.model_id.as_str()).collect();
    assert!(!ids.iter().any(|id| id.starts_with("openai:")));
    assert!(!ids.iter().any(|id| id.starts_with("anthropic:")));
    assert_eq!(ids, vec!["gemini:gemini-2.5-pro", "groq:qwen3-32b"]);

    // With TPM metadata: low-TPM free tier provider ranks after high-headroom provider
    let mut tpm = BTreeMap::new();
    tpm.insert("gemini".to_string(), 6_000u32);
    tpm.insert("groq".to_string(), 100_000u32);
    let ranked_tpm =
        rank_cross_family_judge_models_with_tpm("openai:gpt-5", &models, &excluded, &tpm);
    assert_eq!(ranked_tpm[0].model_id, "groq:qwen3-32b");
}

#[test]
fn inv05_plan_completion_blocks_when_outcome_unknown_unresolved() {
    use orbit_core::{
        validate_plan_completion, CoreError, DagFailurePolicy, EffectId, ExecutionPlan, PlanId,
        PlanStatus, PlannedTaskSpec, SupervisionPolicy,
    };

    let now = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();
    let plan = ExecutionPlan {
        plan_id: PlanId::from_uuid(Uuid::from_u128(10)),
        workflow_id: WorkflowId::from_uuid(Uuid::from_u128(20)),
        goal: "Ship safely".to_string(),
        plan_version: 1,
        schema_version: 1,
        planner_model_id: "planner".to_string(),
        tasks: vec![PlannedTaskSpec {
            node_key: "step1".to_string(),
            agent_id: Uuid::from_u128(30).to_string(),
            description: "run".to_string(),
            input: json!({}),
            depends_on: vec![],
            required_capabilities: vec![],
            routing_mode: None,
            priority: Default::default(),
            estimated_cost_nano_usd: 0,
            acceptance_criteria: vec![],
        }],
        failure_policy: DagFailurePolicy::default(),
        supervision_policy: SupervisionPolicy::default(),
        status: PlanStatus::Executing,
        replan_count: 0,
        rejection_reason: None,
        short_circuited_single_agent: false,
        created_at: now,
    };

    let eff = EffectId::from_uuid(Uuid::from_u128(99));
    let err = validate_plan_completion(&plan, true, Some(eff)).unwrap_err();
    assert!(matches!(err, CoreError::BlindRetryForbidden { effect_id } if effect_id == eff));
    assert!(validate_plan_completion(&plan, false, None).is_ok());
}
