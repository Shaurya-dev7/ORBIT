//! Regression tests covering all CodeRabbit PR #24 findings (`#2`–`#14`).

use orbit_core::{
    evaluate_deterministic_check, parse_rate_limit_headers, plan_context_compaction,
    scan_and_transform_text, CircuitState, CompactionConfig, CompactionMessage, CompactionRole,
    DispatchPermit, PiiAction, PiiEntityKind, PiiPolicyConfig, PiiRegionPreset, PiiStreamBuffer,
    PiiTokenVault, ProviderHealthConfig, ProviderHealthState, UpstreamErrorKind,
    VerificationCheckSpec,
};
use serde_json::json;
use time::{Duration, OffsetDateTime};

fn all_pii_policy(action: PiiAction) -> PiiPolicyConfig {
    PiiPolicyConfig {
        enabled: true,
        preset: PiiRegionPreset::Custom,
        action,
        enabled_entities: vec![
            PiiEntityKind::Email,
            PiiEntityKind::Phone,
            PiiEntityKind::CreditCard,
            PiiEntityKind::IndianAadhaar,
            PiiEntityKind::Ipv4,
        ],
        ..Default::default()
    }
}

#[test]
fn cr24_pii_detokenize_bounded_suffix_linear() {
    let mut vault = PiiTokenVault::new();
    let tok = vault.tokenize(PiiEntityKind::Email, "alice@example.com");
    let spam = format!("{}{}", "[PII_TOKEN_".repeat(5000), tok);
    let out = vault.detokenize_text(&spam);
    assert!(out.ends_with("alice@example.com"));
}

#[test]
fn cr24_pii_right_boundary_punct_and_html_tags() {
    let cfg = all_pii_policy(PiiAction::Mask);
    let r1 = scan_and_transform_text("card 4532015112830366!", &cfg, None).unwrap();
    assert!(r1.total_redactions >= 1, "bang boundary bypassed: {r1:?}");
    assert!(!r1.transformed_text.contains("4532015112830366"));

    let r2 = scan_and_transform_text("<b>4532015112830366</b>", &cfg, None).unwrap();
    assert!(r2.total_redactions >= 1, "HTML tag bypassed: {r2:?}");
    assert!(!r2.transformed_text.contains("4532015112830366"));
}

#[test]
fn cr24_pii_aadhaar_uuid_requires_full_uuid_prefix() {
    let cfg = all_pii_policy(PiiAction::Mask);
    let non_uuid = scan_and_transform_text("reference abcd-234567890124", &cfg, None).unwrap();
    assert!(
        non_uuid.total_redactions >= 1,
        "4-hex prefix falsely suppressed Aadhaar: {non_uuid:?}"
    );
    assert!(!non_uuid.transformed_text.contains("234567890124"));

    let real_uuid =
        scan_and_transform_text("id 12345678-1234-1234-abcd-234567890124", &cfg, None).unwrap();
    assert_eq!(real_uuid.total_redactions, 0);
}

#[test]
fn cr24_pii_ipv4_version_prefix_matches_whole_word() {
    let cfg = all_pii_policy(PiiAction::Mask);
    let srv = scan_and_transform_text("server 192.0.2.1", &cfg, None).unwrap();
    assert!(srv.total_redactions >= 1, "server matched 'ver': {srv:?}");
    assert!(!srv.transformed_text.contains("192.0.2.1"));

    let ver = scan_and_transform_text("ver 1.2.3.4", &cfg, None).unwrap();
    assert_eq!(ver.total_redactions, 0);
}

#[test]
fn cr24_pii_phone_iso_date_validates_calendar_fields() {
    let cfg = all_pii_policy(PiiAction::Mask);
    let bad_date = scan_and_transform_text("call 0207-94-60958 now", &cfg, None).unwrap();
    assert!(
        bad_date.total_redactions >= 1,
        "invalid month 94 bypassed phone scan: {bad_date:?}"
    );
    assert!(!bad_date.transformed_text.contains("0207-94-60958"));

    let good_date = scan_and_transform_text("ts 2026-12-28 14-30", &cfg, None).unwrap();
    assert_eq!(good_date.total_redactions, 0);
}

#[test]
fn cr24_pii_stream_buffer_never_splits_email_at_256_bytes() {
    let cfg = all_pii_policy(PiiAction::Mask);
    let input = format!(
        "{}1 alice123@example.com {}",
        "a".repeat(178),
        "z".repeat(56)
    );
    assert_eq!(input.len(), 257);
    let mut buf = PiiStreamBuffer::new();
    let (h, _) = buf.push_chunk(&input, &cfg, None).unwrap();
    let (t, _) = buf.flush(&cfg, None).unwrap();
    let full = format!("{h}{t}");
    assert!(
        !full.contains("alice123@example.com"),
        "stream split leaked email: {full}"
    );
}

#[test]
fn cr24_provider_health_subsecond_retry_after_and_probe_ownership() {
    // #9: sub-second future RFC2822 Retry-After rounds up to 1s instead of truncating to 0
    let now = OffsetDateTime::from_unix_timestamp_nanos(1_700_000_000_500_000_000).unwrap();
    let hdr_val = (now + Duration::milliseconds(500))
        .format(&time::format_description::well_known::Rfc2822)
        .unwrap();
    let headers = vec![
        ("retry-after".to_string(), hdr_val),
        (
            "x-ratelimit-remaining-requests".to_string(),
            "0".to_string(),
        ),
    ];
    let hint = parse_rate_limit_headers(&headers, now);
    assert_eq!(hint.effective_cooldown_secs(), Some(1));

    // #10: stale non-probe CallerFault must NOT clear the active HalfOpen probe token
    let cfg = ProviderHealthConfig::default();
    let mut st = ProviderHealthState::new("p1", &cfg);
    st.circuit = CircuitState::Open {
        opened_at: now - Duration::seconds(60),
        cooldown_until: now - Duration::seconds(1),
        reason: UpstreamErrorKind::Overloaded,
    };
    let (permit, tok) = st.try_acquire_dispatch_with_token(now);
    assert_eq!(permit, DispatchPermit::HalfOpenProbe);
    assert!(tok.is_some());

    st.record_failure_for_probe(
        None,
        UpstreamErrorKind::CallerFault,
        &parse_rate_limit_headers(&[], now),
        &cfg,
        now,
    );
    assert!(
        matches!(
            st.circuit,
            CircuitState::HalfOpen {
                probe_in_flight: true
            }
        ),
        "non-owner CallerFault must not clear active canary probe"
    );
    assert_eq!(
        st.try_acquire_dispatch(now),
        DispatchPermit::BlockedProbeInFlight
    );

    st.record_failure_for_probe(
        tok,
        UpstreamErrorKind::CallerFault,
        &parse_rate_limit_headers(&[], now),
        &cfg,
        now,
    );
    assert!(
        matches!(
            st.circuit,
            CircuitState::HalfOpen {
                probe_in_flight: false
            }
        ),
        "owning probe CallerFault must release canary flag"
    );
}

#[test]
fn cr24_inventory_grounding_numeric_prefixes_and_adjacent_brackets() {
    let check_num = VerificationCheckSpec::InventoryGrounding {
        allowed_identifiers: vec![],
        pattern_regex: Some("iso3166:".to_string()),
        forbid_unlisted: true,
        max_unlisted: 0,
    };
    let o1 = evaluate_deterministic_check(0, &check_num, &json!({"text": "code iso3166:ZZ"}));
    assert!(!o1.passed, "iso3166:ZZ must be caught: {o1:?}");

    let check_adj = VerificationCheckSpec::InventoryGrounding {
        allowed_identifiers: vec!["arxiv:2401.00001".into(), "arxiv:2402.00002".into()],
        pattern_regex: None,
        forbid_unlisted: true,
        max_unlisted: 0,
    };
    let o2 = evaluate_deterministic_check(
        0,
        &check_adj,
        &json!({"text": "[arxiv:2401.00001][arxiv:2402.00002]"}),
    );
    assert!(o2.passed, "adjacent bracketed citations merged: {o2:?}");
}

#[test]
fn cr24_compaction_preserves_tool_calls_cost_and_json() {
    let content = "a".repeat(4000);
    let tool_calls_json = format!("[{{\"id\":\"tc1\",\"args\":\"{}\"}}]", "x".repeat(4000));
    let content_toks = orbit_core::estimate_tokens_approx(&content);
    let tc_toks = orbit_core::estimate_tokens_approx(&tool_calls_json);
    let msgs = vec![
        CompactionMessage {
            index: 0,
            role: CompactionRole::System,
            content: "sys".into(),
            tool_call_id: None,
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: true,
            is_steering: false,
            estimated_tokens: Some(1),
        },
        CompactionMessage {
            index: 1,
            role: CompactionRole::Assistant,
            content,
            tool_call_id: None,
            has_tool_calls: true,
            tool_calls_json: Some(tool_calls_json.clone()),
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(content_toks + tc_toks),
        },
        CompactionMessage {
            index: 2,
            role: CompactionRole::User,
            content: "latest".into(),
            tool_call_id: None,
            has_tool_calls: false,
            tool_calls_json: None,
            pinned: false,
            is_steering: false,
            estimated_tokens: Some(2),
        },
    ];
    let cfg = CompactionConfig {
        context_window_tokens: 1500,
        preserve_recent_turns: 1,
        ..Default::default()
    };
    let plan = plan_context_compaction(&msgs, &cfg);
    // Stage 1 must retain the non-content tool_calls token cost on msg[1]
    assert!(
        plan.compacted_messages[1].estimated_tokens.unwrap_or(0) >= tc_toks,
        "Stage 1 dropped retained tool_calls cost: {:?}",
        plan.compacted_messages[1]
    );
    // Original tool_calls JSON must remain present either inline or in an offload span
    assert_eq!(
        plan.compacted_messages[1].tool_calls_json.as_deref(),
        Some(tool_calls_json.as_str())
    );
}
