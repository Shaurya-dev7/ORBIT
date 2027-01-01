//! Unit + `proptest` suites for Upgrade Phase 3.1:
//! - Prefix-preserving staged context compaction (Stage 0 / Stage 1 / Stage 2)
//! - KV-prefix, steering, `<system-reminder>`, and tool-pair integrity
//! - UTF-8 multi-byte preview safety
//! - Capability-filtered BM25 tool search (`INV-06` zero-leakage)
//! - Read-only parallel tool batch validation (`INV-05`) & monotonic taint join

use std::collections::BTreeMap;

use orbit_core::{
    estimate_tokens_approx, merge_batch_taints, plan_context_compaction,
    plan_context_compaction_with_cache_state, search_authorized_tools, sha256_hex,
    validate_readonly_tool_batch, BatchToolItem, BatchValidationConfig, Capability,
    CapabilityGrant, CompactionConfig, CompactionMessage, CompactionRole, CompactionStage,
    ContentDigest, CoreError, GrantId, StepKey, TaintState, ToolId, ToolKind, ToolReplayPolicy,
    ToolSearchQuery, ToolSideEffectClass, ToolSpec, ToolTrustLevel, WildcardPolicy,
};
use proptest::prelude::*;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

fn test_now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap()
}

fn msg(index: usize, role: CompactionRole, content: &str) -> CompactionMessage {
    CompactionMessage {
        index,
        role,
        content: content.to_string(),
        tool_call_id: None,
        has_tool_calls: false,
        tool_calls_json: None,
        pinned: false,
        is_steering: false,
        estimated_tokens: None,
    }
}

fn digest_of(bytes: &[u8]) -> ContentDigest {
    ContentDigest::new(sha256_hex(bytes)).unwrap()
}

fn make_tool(
    name: &str,
    kind: ToolKind,
    side_effect: ToolSideEffectClass,
    description: &str,
    quarantined: bool,
) -> ToolSpec {
    let now = test_now();
    ToolSpec {
        tool_id: ToolId::from_uuid(Uuid::new_v4()),
        name: name.to_string(),
        kind,
        description: description.to_string(),
        input_schema_json:
            r#"{"type":"object","properties":{"query":{"type":"string","description":"search query"}}}"#
                .to_string(),
        pinned_definition_digest: digest_of(name.as_bytes()),
        trust_level: ToolTrustLevel::Trusted,
        side_effect_class: side_effect,
        default_replay_policy: ToolReplayPolicy::Replay,
        endpoint_url: (kind == ToolKind::Http)
            .then(|| "https://api.example.com/v1/search".to_string()),
        root_dir: (kind == ToolKind::Filesystem).then(|| "/workspace".to_string()),
        quarantined,
        timeout_ms: 5_000,
        sandbox_policy: None,
        wasm_artifact_ref: None,
        created_at: now,
    }
}

#[test]
fn compaction_stage_0_1_2_progression_and_reversibility() {
    let cfg = CompactionConfig {
        context_window_tokens: 1_000,
        stage1_trigger_ratio: 0.65,
        stage2_trigger_ratio: 0.80,
        preserve_recent_turns: 2,
        min_mask_bytes: 200,
        preview_chars: 40,
        ..CompactionConfig::default()
    };

    // Stage 0: Below 65% (650 tokens) -> untouched
    let small_msgs = vec![
        msg(0, CompactionRole::System, "You are ORBIT."),
        msg(1, CompactionRole::User, "Hello"),
        msg(2, CompactionRole::Assistant, "Hi there!"),
    ];
    let p0 = plan_context_compaction(&small_msgs, &cfg);
    assert_eq!(p0.stage, CompactionStage::None);
    assert_eq!(p0.tokens_saved, 0);
    assert!(p0.offload_spans.is_empty());
    assert_eq!(p0.compacted_messages, small_msgs);

    // Stage 1: Between 65% (650) and 80% (800) with a bulky middle tool output
    let bulky_tool = "x".repeat(2_600); // ~654 tokens
    let mut s1_msgs = vec![
        msg(0, CompactionRole::System, "System prompt"),
        msg(1, CompactionRole::User, "Inspect file"),
        CompactionMessage {
            tool_call_id: Some("call_1".to_string()),
            ..msg(2, CompactionRole::Tool, &bulky_tool)
        },
        msg(3, CompactionRole::User, "Next step"),
        msg(4, CompactionRole::Assistant, "Working on it"),
    ];
    let p1 = plan_context_compaction(&s1_msgs, &cfg);
    assert_eq!(p1.stage, CompactionStage::Stage1ObservationMasking);
    assert!(p1.tokens_saved > 0);
    assert!(p1.compacted_estimated_tokens <= 800);
    assert_eq!(p1.offload_spans.len(), 1);
    assert_eq!(p1.offload_spans[0].raw_payload_utf8, bulky_tool);
    assert_eq!(
        p1.offload_spans[0].content_digest,
        digest_of(bulky_tool.as_bytes())
    );
    assert!(p1.compacted_messages[2].content.contains(&format!(
        "orbit://artifact/{}",
        p1.offload_spans[0].content_digest
    )));

    // Stage 2: Above 80% even after Stage 1 -> folds remaining middle turns
    for i in 0..18 {
        s1_msgs.insert(
            3 + i,
            msg(
                3 + i,
                if i % 2 == 0 {
                    CompactionRole::User
                } else {
                    CompactionRole::Assistant
                },
                &"mid-turn-analysis ".repeat(8), // 144B (< min_mask_bytes=200), ~40 tokens each -> >800 post-S1
            ),
        );
    }
    for (idx, m) in s1_msgs.iter_mut().enumerate() {
        m.index = idx;
    }
    let p2 = plan_context_compaction(&s1_msgs, &cfg);
    assert_eq!(p2.stage, CompactionStage::Stage2StructuredRollup);
    assert!(p2.tokens_saved > 0);
    assert!(p2
        .offload_spans
        .iter()
        .any(|s| s.span_id.starts_with("span-s2-")));
}

#[test]
fn compaction_preserves_kv_prefix_steering_system_reminder_and_tool_pairs() {
    let cfg = CompactionConfig {
        context_window_tokens: 500,
        stage1_trigger_ratio: 0.50,
        stage2_trigger_ratio: 0.70,
        preserve_recent_turns: 1, // Would land on Tool at index 6 without pair protection!
        min_mask_bytes: 120,
        preview_chars: 30,
        ..CompactionConfig::default()
    };

    let msgs = vec![
        msg(0, CompactionRole::System, "Frozen system prefix"),
        msg(1, CompactionRole::Developer, "Frozen developer prefix"),
        msg(2, CompactionRole::Tool, &"bulky-tool-output-".repeat(40)),
        CompactionMessage {
            is_steering: true,
            ..msg(3, CompactionRole::User, "STEERING: switch to plan B")
        },
        msg(
            4,
            CompactionRole::User,
            "<system-reminder>Keep secrets out of logs</system-reminder>",
        ),
        CompactionMessage {
            has_tool_calls: true,
            ..msg(5, CompactionRole::Assistant, "Calling tool_z")
        },
        CompactionMessage {
            tool_call_id: Some("call_z".to_string()),
            ..msg(6, CompactionRole::Tool, &"recent-tool-result-".repeat(20))
        },
    ];

    let plan = plan_context_compaction(&msgs, &cfg);
    assert_eq!(plan.prefix_preserved_count, 2);
    // Tail expanded from 1 to 2 so index 5 (Assistant has_tool_calls) + 6 (Tool) stay paired
    assert_eq!(plan.recent_preserved_count, 2);
    assert_eq!(plan.compacted_messages[0], msgs[0]);
    assert_eq!(plan.compacted_messages[1], msgs[1]);
    assert!(plan
        .compacted_messages
        .iter()
        .any(|m| m.content == "STEERING: switch to plan B"));
    assert!(plan.compacted_messages.iter().any(|m| m
        .content
        .contains("<system-reminder>Keep secrets out of logs</system-reminder>")));
    let len = plan.compacted_messages.len();
    assert_eq!(plan.compacted_messages[len - 2], msgs[5]);
    assert_eq!(plan.compacted_messages[len - 1], msgs[6]);
}

#[test]
fn compaction_utf8_multibyte_preview_never_panics() {
    let cfg = CompactionConfig {
        context_window_tokens: 200,
        stage1_trigger_ratio: 0.40,
        stage2_trigger_ratio: 0.95,
        preserve_recent_turns: 1,
        min_mask_bytes: 100,
        preview_chars: 17,
        ..CompactionConfig::default()
    };
    let hindi_cjk = "नमस्ते दुनिया 🚀 日本語テスト — ".repeat(40);
    let msgs = vec![
        msg(0, CompactionRole::System, "Prefix"),
        msg(1, CompactionRole::Tool, &hindi_cjk),
        msg(2, CompactionRole::User, "Done?"),
    ];
    let plan = plan_context_compaction(&msgs, &cfg);
    assert_eq!(plan.stage, CompactionStage::Stage1ObservationMasking);
    assert!(plan.compacted_messages[1].content.contains("नमस्ते दुनिया 🚀"));
}

#[test]
fn bm25_tool_search_enforces_inv06_zero_leakage_and_ranking() {
    let now = test_now();
    let t_git_search = make_tool(
        "github.search_issues",
        ToolKind::Mcp,
        ToolSideEffectClass::ReadOnly,
        "Search GitHub repository issues and pull requests",
        false,
    );
    let t_fs_read = make_tool(
        "fs_read_file",
        ToolKind::Filesystem,
        ToolSideEffectClass::ReadOnly,
        "Read source files from workspace",
        false,
    );
    let t_secret_unauth = make_tool(
        "github.delete_repo",
        ToolKind::Mcp,
        ToolSideEffectClass::Mutating,
        "Delete GitHub repository permanently",
        false,
    );
    let t_quarantined = make_tool(
        "github.quarantined_tool",
        ToolKind::Mcp,
        ToolSideEffectClass::ReadOnly,
        "Quarantined GitHub helper",
        true,
    );
    let t_expired = make_tool(
        "http_expired_tool",
        ToolKind::Http,
        ToolSideEffectClass::ReadOnly,
        "Expired HTTP endpoint tool",
        false,
    );
    let catalog = vec![
        t_git_search,
        t_fs_read,
        t_secret_unauth,
        t_quarantined,
        t_expired,
    ];

    let grants = vec![
        CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::mcp_tool("github", "search_issues", WildcardPolicy::Deny)
                .unwrap(),
            expires_at: now + Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        },
        CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::mcp_tool("github", "quarantined_tool", WildcardPolicy::Deny)
                .unwrap(),
            expires_at: now + Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        },
        CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::fs_read("/workspace", WildcardPolicy::Deny).unwrap(),
            expires_at: now + Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        },
        // Expired grant must NOT authorize http_expired_tool
        CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::net_egress("api.example.com", WildcardPolicy::Deny).unwrap(),
            expires_at: now - Duration::seconds(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        },
        // Revoked grant must NOT authorize github.delete_repo
        CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::mcp_tool("github", "delete_repo", WildcardPolicy::Deny)
                .unwrap(),
            expires_at: now + Duration::hours(1),
            revoked: true,
            bound_params: std::collections::BTreeMap::new(),
        },
    ];

    // 1. Authorized query ranks github.search_issues top-1
    let hits = search_authorized_tools(
        &ToolSearchQuery {
            query: "github search issues".to_string(),
            max_results: 5,
            include_quarantined: false,
            side_effect_filter: None,
        },
        &catalog,
        &grants,
        now,
    );
    assert!(!hits.is_empty());
    assert_eq!(hits[0].name, "github.search_issues");

    // 2. Unauthorized / revoked / expired / quarantined tools are invisible even on exact name query
    for forbidden in [
        "github.delete_repo",
        "http_expired_tool",
        "github.quarantined_tool",
    ] {
        let leak = search_authorized_tools(
            &ToolSearchQuery {
                query: forbidden.to_string(),
                max_results: 10,
                include_quarantined: false,
                side_effect_filter: None,
            },
            &catalog,
            &grants,
            now,
        );
        assert!(
            leak.iter().all(|h| h.name != forbidden),
            "forbidden tool {forbidden} leaked in search results"
        );
    }
}

#[test]
fn readonly_batch_validator_enforces_inv05_and_taint_join() {
    let ro_a = make_tool(
        "read_a",
        ToolKind::Filesystem,
        ToolSideEffectClass::ReadOnly,
        "read a",
        false,
    );
    let ro_b = make_tool(
        "read_b",
        ToolKind::Mcp,
        ToolSideEffectClass::ReadOnly,
        "read b",
        false,
    );
    let mut_c = make_tool(
        "write_c",
        ToolKind::Filesystem,
        ToolSideEffectClass::Mutating,
        "write c",
        false,
    );

    let mut resolved = BTreeMap::new();
    resolved.insert(ro_a.name.clone(), ro_a);
    resolved.insert(ro_b.name.clone(), ro_b);
    resolved.insert(mut_c.name.clone(), mut_c);

    let cfg = BatchValidationConfig {
        max_batch_size: 4,
        max_concurrency: 2,
    };

    // 1. Clean ReadOnly batch passes with bounded effective_concurrency
    let clean_items = vec![
        BatchToolItem {
            index: 0,
            tool_name: "read_a".to_string(),
            step_key: StepKey::new("step_a").unwrap(),
            arguments_digest: digest_of(b"{}"),
        },
        BatchToolItem {
            index: 1,
            tool_name: "read_b".to_string(),
            step_key: StepKey::new("step_b").unwrap(),
            arguments_digest: digest_of(b"{}"),
        },
    ];
    let ok = validate_readonly_tool_batch(&clean_items, &resolved, &cfg).unwrap();
    assert_eq!(ok.effective_concurrency, 2);

    // 2. Mutating tool inside batch -> MUTATING_TOOL_NOT_ALLOWED_IN_BATCH
    let mut_items = vec![
        clean_items[0].clone(),
        BatchToolItem {
            index: 1,
            tool_name: "write_c".to_string(),
            step_key: StepKey::new("step_c").unwrap(),
            arguments_digest: digest_of(b"{}"),
        },
    ];
    let err_mut = validate_readonly_tool_batch(&mut_items, &resolved, &cfg).unwrap_err();
    assert_eq!(err_mut.code(), "MUTATING_TOOL_NOT_ALLOWED_IN_BATCH");

    // 3. Duplicate step_key -> INVALID_TOOL_BATCH
    let dup_items = vec![
        clean_items[0].clone(),
        BatchToolItem {
            index: 1,
            tool_name: "read_b".to_string(),
            step_key: StepKey::new("step_a").unwrap(),
            arguments_digest: digest_of(b"{}"),
        },
    ];
    let err_dup = validate_readonly_tool_batch(&dup_items, &resolved, &cfg).unwrap_err();
    assert!(matches!(err_dup, CoreError::InvalidToolBatch { .. }));
    assert_eq!(err_dup.code(), "INVALID_TOOL_BATCH");

    // 4. Monotonic batch taint join: Trusted + UntrustedExternal + ConfidentialInternal -> TaintedConfidential
    let joined = merge_batch_taints(
        &TaintState::Clean,
        &[
            (ToolTrustLevel::Trusted, "read_a".to_string()),
            (ToolTrustLevel::UntrustedExternal, "web_fetch".to_string()),
            (ToolTrustLevel::ConfidentialInternal, "vault_db".to_string()),
        ],
    );
    assert!(matches!(
        joined,
        TaintState::TaintedConfidential { ref sources } if sources.contains(&"web_fetch".to_string())
    ));
}

proptest! {
    #[test]
    fn prop_compaction_invariants_hold_for_arbitrary_conversations(
        prefix_len in 0usize..3,
        mid_lens in prop::collection::vec(100usize..3000, 1..10),
        tail_len in 1usize..4,
        window in 200u64..4000,
    ) {
        let mut msgs = Vec::new();
        let mut idx = 0usize;
        for p in 0..prefix_len {
            msgs.push(msg(idx, CompactionRole::System, &format!("sys-{p}")));
            idx += 1;
        }
        for len in &mid_lens {
            msgs.push(msg(idx, CompactionRole::Tool, &"a".repeat(*len)));
            idx += 1;
        }
        for t in 0..tail_len {
            msgs.push(msg(idx, CompactionRole::User, &format!("tail-{t}")));
            idx += 1;
        }

        let cfg = CompactionConfig {
            context_window_tokens: window,
            stage1_trigger_ratio: 0.65,
            stage2_trigger_ratio: 0.80,
            preserve_recent_turns: tail_len,
            min_mask_bytes: 512,
            preview_chars: 64,
            ..CompactionConfig::default()
        };

        let plan = plan_context_compaction(&msgs, &cfg);
        if plan.stage != CompactionStage::None {
            prop_assert!(plan.compacted_estimated_tokens <= plan.original_estimated_tokens);
            prop_assert_eq!(plan.tokens_saved, plan.original_estimated_tokens - plan.compacted_estimated_tokens);
        }
        for p in 0..plan.prefix_preserved_count {
            prop_assert_eq!(&plan.compacted_messages[p], &msgs[p]);
        }
        for span in &plan.offload_spans {
            prop_assert_eq!(&span.content_digest, &digest_of(span.raw_payload_utf8.as_bytes()));
            prop_assert_eq!(span.byte_len, span.raw_payload_utf8.len());
        }
    }

    #[test]
    fn prop_estimate_tokens_approx_never_panics(s in "\\PC{0,500}") {
        let est = estimate_tokens_approx(&s);
        prop_assert!(est >= 4);
    }
}

#[test]
fn cache_aware_compaction_defers_warm_cache_at_75pct_and_compacts_at_88pct() {
    let cfg = CompactionConfig {
        context_window_tokens: 1_000,
        stage1_trigger_ratio: 0.65,
        stage2_trigger_ratio: 0.80,
        preserve_recent_turns: 1,
        min_mask_bytes: 200,
        preview_chars: 40,
        warm_cache_hit_ratio_threshold: 0.50,
        warm_cache_defer_until_window_ratio: 0.85,
        ..Default::default()
    };

    let msgs_75 = vec![
        CompactionMessage {
            index: 0,
            role: CompactionRole::System,
            content: "System prefix".to_string(),
            tool_call_id: None,
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(50),
        },
        CompactionMessage {
            index: 1,
            role: CompactionRole::Tool,
            content: "A".repeat(2600),
            tool_call_id: Some("call_1".to_string()),
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(650),
        },
        CompactionMessage {
            index: 2,
            role: CompactionRole::User,
            content: "Next".to_string(),
            tool_call_id: None,
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(50),
        },
    ];
    let warm_75 = plan_context_compaction_with_cache_state(&msgs_75, &cfg, Some(0.75));
    assert_eq!(warm_75.stage, CompactionStage::None);
    assert_eq!(warm_75.tokens_saved, 0);

    let cold_75 = plan_context_compaction_with_cache_state(&msgs_75, &cfg, Some(0.10));
    assert_ne!(cold_75.stage, CompactionStage::None);
    assert!(cold_75.tokens_saved > 0);

    let mut msgs_88 = msgs_75;
    msgs_88[1].estimated_tokens = Some(780);
    let warm_88 = plan_context_compaction_with_cache_state(&msgs_88, &cfg, Some(0.90));
    assert_ne!(warm_88.stage, CompactionStage::None);
    assert!(warm_88.tokens_saved > 0);
}
