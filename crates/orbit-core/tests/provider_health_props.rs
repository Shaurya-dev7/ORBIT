use std::collections::BTreeMap;

use orbit_core::{
    classify_upstream_error, parse_rate_limit_headers, prefix_affinity_key,
    rank_candidates_by_health, rank_candidates_with_affinity, CircuitState, DispatchPermit,
    EffectiveCircuitState, ModelCostTier, ParsedRateLimitHint, ProviderHealthConfig,
    ProviderHealthState, UpstreamErrorKind, WorkflowId,
};
use proptest::prelude::*;
use time::{Duration, OffsetDateTime};

fn now_ts() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap()
}

fn hdrs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn parses_all_four_rate_limit_header_formats_and_ignores_garbage() {
    let now = now_ts();

    // 1. Standard Retry-After + retry-after-ms + clamping
    let p1 = parse_rate_limit_headers(&hdrs(&[("Retry-After", "12")]), now);
    assert_eq!(p1.retry_after_secs, Some(12));
    assert_eq!(p1.effective_cooldown_secs(), Some(12));

    let p2 = parse_rate_limit_headers(&hdrs(&[("retry-after-ms", "1500")]), now);
    assert_eq!(p2.retry_after_secs, Some(2));

    let p_clamp = parse_rate_limit_headers(
        &hdrs(&[
            ("retry-after", "0"),
            ("x-ratelimit-reset-requests", "9999s"),
        ]),
        now,
    );
    assert_eq!(p_clamp.retry_after_secs, Some(1));
    assert_eq!(p_clamp.reset_after_secs, Some(300));

    // 2. Groq/OpenAI Go durations
    let p_groq = parse_rate_limit_headers(
        &hdrs(&[
            ("x-ratelimit-reset-requests", "2m59.56s"),
            ("x-ratelimit-remaining-requests", "0"),
        ]),
        now,
    );
    assert_eq!(p_groq.reset_after_secs, Some(180));
    assert_eq!(p_groq.remaining_requests, Some(0));

    let p_ms = parse_rate_limit_headers(&hdrs(&[("x-ratelimit-reset-tokens", "500ms")]), now);
    assert_eq!(p_ms.reset_after_secs, Some(1));

    let p_hr = parse_rate_limit_headers(&hdrs(&[("x-ratelimit-reset-requests", "1h2m")]), now);
    assert_eq!(p_hr.reset_after_secs, Some(300));

    // 3. OpenRouter epoch ms
    let target_ms = (now.unix_timestamp() + 25) * 1000;
    let p_or =
        parse_rate_limit_headers(&hdrs(&[("x-ratelimit-reset", &target_ms.to_string())]), now);
    assert_eq!(p_or.reset_after_secs, Some(25));

    // 4. Anthropic RFC 3339 timestamp
    let future_rfc3339 = (now + Duration::seconds(18))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let p_anth = parse_rate_limit_headers(
        &hdrs(&[
            ("anthropic-ratelimit-requests-reset", &future_rfc3339),
            ("anthropic-ratelimit-requests-remaining", "4"),
        ]),
        now,
    );
    assert_eq!(p_anth.reset_after_secs, Some(18));
    assert_eq!(p_anth.remaining_requests, Some(4));

    // 5. Garbage/malformed headers never panic
    let p_bad = parse_rate_limit_headers(
        &hdrs(&[
            ("retry-after", "not-a-date-or-number"),
            ("x-ratelimit-reset-requests", "abcxyz"),
            ("x-ratelimit-reset", "-99"),
            ("anthropic-ratelimit-requests-reset", "bad-ts"),
        ]),
        now,
    );
    assert_eq!(p_bad, ParsedRateLimitHint::default());
}

#[test]
fn classifies_upstream_errors_accurately() {
    assert_eq!(
        classify_upstream_error(429, "too many requests"),
        UpstreamErrorKind::RateLimited
    );
    assert_eq!(
        classify_upstream_error(429, r#"{"error":"enforced_spend_limit_reached"}"#),
        UpstreamErrorKind::QuotaExhausted
    );
    assert_eq!(
        classify_upstream_error(402, "payment required"),
        UpstreamErrorKind::QuotaExhausted
    );
    assert_eq!(
        classify_upstream_error(529, "overloaded_error"),
        UpstreamErrorKind::Overloaded
    );
    assert_eq!(
        classify_upstream_error(498, "flex tier capacity"),
        UpstreamErrorKind::Overloaded
    );
    assert_eq!(
        classify_upstream_error(401, "invalid api key"),
        UpstreamErrorKind::AuthFailed
    );

    let caller = classify_upstream_error(400, "invalid json schema");
    assert_eq!(caller, UpstreamErrorKind::CallerFault);
    assert!(!caller.is_provider_fault());
    assert!(!caller.should_failover());
}

#[test]
fn three_state_circuit_breaker_and_single_canary_probe() {
    let cfg = ProviderHealthConfig::default();
    let mut st = ProviderHealthState::new("groq", &cfg);
    let t0 = now_ts();

    // CallerFault does NOT penalize or open circuit
    assert!(st
        .record_failure(
            UpstreamErrorKind::CallerFault,
            &ParsedRateLimitHint::default(),
            &cfg,
            t0
        )
        .is_none());
    assert_eq!(st.effective_state(t0), EffectiveCircuitState::Closed);

    // 3 consecutive 503s open the circuit
    assert!(st
        .record_failure(
            UpstreamErrorKind::Overloaded,
            &ParsedRateLimitHint::default(),
            &cfg,
            t0
        )
        .is_none());
    assert!(st
        .record_failure(
            UpstreamErrorKind::Overloaded,
            &ParsedRateLimitHint::default(),
            &cfg,
            t0
        )
        .is_none());
    let opened = st
        .record_failure(
            UpstreamErrorKind::Overloaded,
            &ParsedRateLimitHint::default(),
            &cfg,
            t0,
        )
        .expect("3rd failure opens circuit");
    assert_eq!(opened.from, EffectiveCircuitState::Closed);
    assert_eq!(opened.to, EffectiveCircuitState::Open);

    // Blocked during cooldown
    assert!(matches!(
        st.try_acquire_dispatch(t0 + Duration::seconds(2)),
        DispatchPermit::BlockedCooldown { .. }
    ));

    // Past cooldown: exactly 1 canary probe allowed, 2nd caller blocked
    let t_after = t0 + Duration::seconds(30);
    assert_eq!(
        st.try_acquire_dispatch(t_after),
        DispatchPermit::HalfOpenProbe
    );
    assert_eq!(
        st.try_acquire_dispatch(t_after),
        DispatchPermit::BlockedProbeInFlight
    );

    // Probe failure immediately re-opens with increased backoff
    let re_opened = st
        .record_failure(
            UpstreamErrorKind::ServerTransient,
            &ParsedRateLimitHint::default(),
            &cfg,
            t_after,
        )
        .expect("probe failure re-opens");
    assert_eq!(re_opened.to, EffectiveCircuitState::Open);

    // Advance past second cooldown, acquire probe, succeed -> Closed
    let t_recover = t_after + Duration::seconds(120);
    assert_eq!(
        st.try_acquire_dispatch(t_recover),
        DispatchPermit::HalfOpenProbe
    );
    let closed = st
        .record_success(220.0, &ParsedRateLimitHint::default(), &cfg, t_recover)
        .expect("probe success closes circuit");
    assert_eq!(closed.to, EffectiveCircuitState::Closed);
    assert!(matches!(st.circuit, CircuitState::Closed));
}

#[test]
fn proactive_200_pre_throttling_opens_cooldown_before_429() {
    let cfg = ProviderHealthConfig::default();
    let mut st = ProviderHealthState::new("groq", &cfg);
    let t0 = now_ts();
    assert_eq!(st.try_acquire_dispatch(t0), DispatchPermit::Allowed);

    let hint = parse_rate_limit_headers(
        &hdrs(&[
            ("x-ratelimit-remaining-requests", "0"),
            ("x-ratelimit-reset-requests", "15s"),
        ]),
        t0,
    );
    let tr = st
        .record_success(180.0, &hint, &cfg, t0)
        .expect("remaining=0 opens proactive cooldown");
    assert_eq!(tr.to, EffectiveCircuitState::Open);
    assert_eq!(tr.cooldown_secs, Some(15));
    assert!(matches!(
        st.try_acquire_dispatch(t0 + Duration::seconds(5)),
        DispatchPermit::BlockedCooldown { .. }
    ));
}

#[test]
fn peak_ewma_scoring_and_tier_safe_re_ranking() {
    let cfg = ProviderHealthConfig::default();
    let t0 = now_ts();

    let mut slow_a = ProviderHealthState::new("prov-a", &cfg);
    slow_a.ewma_latency_ms = 4500.0;
    slow_a.has_latency_sample = true;
    for _ in 0..4 {
        let _ = slow_a.record_success(4500.0, &ParsedRateLimitHint::default(), &cfg, t0);
    }
    let _ = slow_a.record_failure(
        UpstreamErrorKind::ServerTransient,
        &ParsedRateLimitHint::default(),
        &cfg,
        t0,
    );

    let mut fast_b = ProviderHealthState::new("prov-b", &cfg);
    let _ = fast_b.record_success(350.0, &ParsedRateLimitHint::default(), &cfg, t0);

    let mut idle_c = ProviderHealthState::new("prov-c", &cfg);
    let _ = idle_c.record_success(450.0, &ParsedRateLimitHint::default(), &cfg, t0);

    let mut open_d = ProviderHealthState::new("prov-d", &cfg);
    let _ = open_d.record_failure(
        UpstreamErrorKind::RateLimited,
        &ParsedRateLimitHint {
            retry_after_secs: Some(14),
            ..Default::default()
        },
        &cfg,
        t0,
    );

    // Same tier: fast_b beats slow_a, open_d is skipped
    let mut map = BTreeMap::new();
    map.insert("prov-a".to_string(), slow_a);
    map.insert("prov-b".to_string(), fast_b.clone());
    map.insert("prov-c".to_string(), idle_c);
    map.insert("prov-d".to_string(), open_d);

    let ranked = rank_candidates_by_health(
        &[
            (0, "prov-a", ModelCostTier::Standard),
            (1, "prov-b", ModelCostTier::Standard),
            (2, "prov-d", ModelCostTier::Standard),
        ],
        &map,
        t0,
        true,
    );
    assert_eq!(ranked.ordered_indices, vec![1, 0]);
    assert_eq!(ranked.skipped_indices, vec![2]);
    assert_eq!(ranked.min_retry_after_secs, Some(14));

    // Heavy in_flight on fast_b pushes overflow onto idle_c
    if let Some(b) = map.get_mut("prov-b") {
        b.in_flight = 5;
    }
    let ranked_inflight = rank_candidates_by_health(
        &[
            (0, "prov-b", ModelCostTier::Standard),
            (1, "prov-c", ModelCostTier::Standard),
        ],
        &map,
        t0,
        true,
    );
    assert_eq!(ranked_inflight.ordered_indices, vec![1, 0]);

    // preserve_tier_order = true prevents Economy from jumping ahead of Standard
    let ranked_tier = rank_candidates_by_health(
        &[
            (0, "prov-a", ModelCostTier::Standard),
            (1, "prov-b", ModelCostTier::Economy),
        ],
        &map,
        t0,
        true,
    );
    assert_eq!(ranked_tier.ordered_indices, vec![0, 1]);
}

proptest! {
    #[test]
    fn prop_provider_health_invariants_hold(
        ops in prop::collection::vec((0u8..4, 1u64..10_000, 0u64..60), 1..100)
    ) {
        let cfg = ProviderHealthConfig::default();
        let mut st = ProviderHealthState::new("p", &cfg);
        let mut now = now_ts();

        for (op, lat_or_hint, dt_secs) in ops {
            now += Duration::seconds(dt_secs as i64);
            match op {
                0 => {
                    let _ = st.try_acquire_dispatch(now);
                }
                1 => {
                    let _ = st.record_success(lat_or_hint as f64, &ParsedRateLimitHint::default(), &cfg, now);
                }
                2 => {
                    let hint = ParsedRateLimitHint {
                        retry_after_secs: Some((lat_or_hint % 300).max(1)),
                        ..Default::default()
                    };
                    let _ = st.record_failure(UpstreamErrorKind::RateLimited, &hint, &cfg, now);
                }
                _ => {
                    let _ = st.record_failure(UpstreamErrorKind::CallerFault, &ParsedRateLimitHint::default(), &cfg, now);
                }
            }

            prop_assert!(st.ewma_latency_ms.is_finite() && st.ewma_latency_ms > 0.0);
            prop_assert!(st.error_rate() >= 0.0 && st.error_rate() <= 1.0);
            prop_assert!(st.cooldown_remaining_secs(now) <= cfg.max_cooldown_secs);
            prop_assert!(st.peak_ewma_score().is_finite() && st.peak_ewma_score() > 0.0);
        }
    }
}

#[test]
fn overloaded_529_with_retry_after_opens_cooldown_immediately() {
    let cfg = ProviderHealthConfig::default();
    let mut st = ProviderHealthState::new("anthropic-529", &cfg);
    let t0 = now_ts();
    assert_eq!(st.try_acquire_dispatch(t0), DispatchPermit::Allowed);

    let err = classify_upstream_error(529, r#"{"error":{"type":"overloaded"}}"#);
    assert_eq!(err, UpstreamErrorKind::Overloaded);
    let hint = parse_rate_limit_headers(&hdrs(&[("retry-after", "2")]), t0);
    let tr = st
        .record_failure(err, &hint, &cfg, t0)
        .expect("529 Overloaded with Retry-After must open cooldown circuit immediately");
    assert_eq!(tr.from, EffectiveCircuitState::Closed);
    assert_eq!(tr.to, EffectiveCircuitState::Open);
    assert_eq!(tr.cooldown_secs, Some(2));
    assert!(matches!(
        st.try_acquire_dispatch(t0 + Duration::seconds(1)),
        DispatchPermit::BlockedCooldown { .. }
    ));
}

#[test]
fn ttft_tpot_ewma_and_prefix_affinity_sticky_routing() {
    let cfg = ProviderHealthConfig::default();
    let t0 = now_ts();
    let wf = WorkflowId::from_uuid(uuid::Uuid::from_u128(42));
    let k1 = prefix_affinity_key(
        Some(wf),
        &[
            serde_json::json!({"role": "system", "content": "Stable system prompt"}),
            serde_json::json!({"role": "user", "content": "Turn 1"}),
        ],
    );
    let k2 = prefix_affinity_key(
        Some(wf),
        &[
            serde_json::json!({"role": "system", "content": "Stable system prompt"}),
            serde_json::json!({"role": "user", "content": "Turn 2"}),
        ],
    );
    assert_eq!(k1, k2);

    let mut prov_a = ProviderHealthState::new("prov-a", &cfg);
    let _ = prov_a.record_success_with_metrics(
        1000.0,
        Some(120.0),
        Some(44),
        &ParsedRateLimitHint::default(),
        &cfg,
        t0,
    );
    assert!(prov_a.ewma_ttft_ms > 0.0);
    assert!(prov_a.ewma_tpot_ms > 0.0);

    let mut prov_b = ProviderHealthState::new("prov-b", &cfg);
    let _ = prov_b.record_success_with_metrics(
        850.0,
        Some(120.0),
        Some(35),
        &ParsedRateLimitHint::default(),
        &cfg,
        t0,
    );

    let mut map = BTreeMap::new();
    map.insert("prov-a".to_string(), prov_a);
    map.insert("prov-b".to_string(), prov_b);

    // Sticky bonus (0.75) keeps Turn 2 on prov-a while healthy and under max_sticky_in_flight
    let sticky = rank_candidates_with_affinity(
        &[
            (0, "prov-a", ModelCostTier::Standard),
            (1, "prov-b", ModelCostTier::Standard),
        ],
        &map,
        t0,
        true,
        Some("prov-a"),
        0.75,
        8,
    );
    assert_eq!(sticky.ordered_indices[0], 0);

    // Exceeding max_sticky_in_flight removes sticky bonus so prov-b wins
    map.get_mut("prov-a").unwrap().in_flight = 8;
    let congested = rank_candidates_with_affinity(
        &[
            (0, "prov-a", ModelCostTier::Standard),
            (1, "prov-b", ModelCostTier::Standard),
        ],
        &map,
        t0,
        true,
        Some("prov-a"),
        0.75,
        8,
    );
    assert_eq!(congested.ordered_indices[0], 1);

    // Cooldown on prov-a immediately fails over to prov-b
    let _ = map.get_mut("prov-a").unwrap().record_failure(
        UpstreamErrorKind::RateLimited,
        &ParsedRateLimitHint {
            retry_after_secs: Some(10),
            ..Default::default()
        },
        &cfg,
        t0,
    );
    let failover = rank_candidates_with_affinity(
        &[
            (0, "prov-a", ModelCostTier::Standard),
            (1, "prov-b", ModelCostTier::Standard),
        ],
        &map,
        t0,
        true,
        Some("prov-a"),
        0.75,
        8,
    );
    assert_eq!(failover.ordered_indices, vec![1]);
}

#[test]
fn half_open_probe_clears_on_caller_fault_and_rate_limit_edge_cases() {
    let cfg = ProviderHealthConfig::default();
    let t0 = OffsetDateTime::from_unix_timestamp(1_770_000_000).unwrap();
    let mut st = ProviderHealthState::new("prov-half", &cfg);

    // Force into Open with 5s cooldown
    let _ = st.record_failure(
        UpstreamErrorKind::RateLimited,
        &ParsedRateLimitHint {
            retry_after_secs: Some(5),
            ..Default::default()
        },
        &cfg,
        t0,
    );
    let t1 = t0 + Duration::seconds(6);
    assert_eq!(st.try_acquire_dispatch(t1), DispatchPermit::HalfOpenProbe);
    // Second caller blocked while probe is in flight
    assert_eq!(
        st.try_acquire_dispatch(t1),
        DispatchPermit::BlockedProbeInFlight
    );
    // CallerFault (HTTP 400/422) must release probe_in_flight instead of deadlocking forever
    assert!(st
        .record_failure(
            UpstreamErrorKind::CallerFault,
            &ParsedRateLimitHint::default(),
            &cfg,
            t1,
        )
        .is_none());
    assert_eq!(st.try_acquire_dispatch(t1), DispatchPermit::HalfOpenProbe);

    // Spaced Go duration "1m 30s" parses cleanly; past reset timestamp does NOT invent 1s cooldown
    let past_epoch = (t0.unix_timestamp() - 10).to_string();
    let hint = parse_rate_limit_headers(
        &[
            (
                "x-ratelimit-reset-requests".to_string(),
                "1m 30s".to_string(),
            ),
            ("x-ratelimit-reset".to_string(), past_epoch),
        ],
        t0,
    );
    assert_eq!(hint.reset_after_secs, Some(90));
    assert_eq!(hint.retry_after_secs, None);
    let past_only = parse_rate_limit_headers(
        &[(
            "x-ratelimit-reset".to_string(),
            (t0.unix_timestamp() - 10).to_string(),
        )],
        t0,
    );
    assert_eq!(past_only.reset_after_secs, None);

    // Remote cooldown serde reason preserved (not downgraded to RateLimited)
    let mut rem = ProviderHealthState::new("prov-rem", &cfg);
    assert!(rem.apply_remote_cooldown(t0 + Duration::seconds(30), "quota_exhausted", t0));
    match rem.circuit {
        CircuitState::Open { reason, .. } => assert_eq!(reason, UpstreamErrorKind::QuotaExhausted),
        other => panic!("expected Open(QuotaExhausted), got {other:?}"),
    }
}
