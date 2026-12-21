use orbit_core::{
    compute_llm_cache_key, evaluate_budget_pressure, is_cache_eligible, select_model,
    BudgetPolicyThresholds, BudgetPressureState, Capability, CapabilityGrant, CapabilitySet,
    CoreError, GrantId, ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, RoutingMode,
    RoutingPreference, WildcardPolicy,
};
use proptest::prelude::*;
use serde_json::json;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

fn test_now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_790_000_000).unwrap()
}

fn catalog() -> Vec<ModelSpec> {
    vec![
        ModelSpec {
            model_id: "economy-fast".into(),
            provider: "mock".into(),
            display_name: "Economy Fast".into(),
            capabilities: vec![
                ModelCapability::FastCheap,
                ModelCapability::StructuredOutput,
            ],
            context_window_tokens: 16_000,
            cost_tier: ModelCostTier::Economy,
            input_nano_usd_per_token: 150,
            output_nano_usd_per_token: 600,
            expected_latency_ms: 80,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
        ModelSpec {
            model_id: "standard-coder".into(),
            provider: "mock".into(),
            display_name: "Standard Coder".into(),
            capabilities: vec![
                ModelCapability::Reasoning,
                ModelCapability::Coding,
                ModelCapability::ToolCalling,
            ],
            context_window_tokens: 64_000,
            cost_tier: ModelCostTier::Standard,
            input_nano_usd_per_token: 1_000,
            output_nano_usd_per_token: 3_000,
            expected_latency_ms: 250,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
        ModelSpec {
            model_id: "premium-reasoner".into(),
            provider: "mock".into(),
            display_name: "Premium Reasoner".into(),
            capabilities: vec![
                ModelCapability::Reasoning,
                ModelCapability::Coding,
                ModelCapability::ToolCalling,
                ModelCapability::LongContext,
            ],
            context_window_tokens: 200_000,
            cost_tier: ModelCostTier::Premium,
            input_nano_usd_per_token: 5_000,
            output_nano_usd_per_token: 15_000,
            expected_latency_ms: 500,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
    ]
}

fn grants_for(models: &[&str], now: OffsetDateTime) -> CapabilitySet {
    let mut set = CapabilitySet::new();
    for m in models {
        set.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::llm(*m, WildcardPolicy::Deny).unwrap(),
            expires_at: now + Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    }
    set
}

#[test]
fn fixed_and_automatic_routing_honor_capabilities_and_grants() {
    let now = test_now();
    let models = catalog();
    let all_grants = grants_for(&["economy-fast", "standard-coder", "premium-reasoner"], now);

    // Fixed picks exact model
    let fixed = select_model(
        &models,
        &RoutingMode::Fixed {
            model_id: "standard-coder".into(),
        },
        &all_grants,
        false,
        now,
    )
    .unwrap();
    assert_eq!(fixed.selected_model_id, "standard-coder");

    // Automatic LowestCost picks economy-fast when no Coding/Reasoning needed
    let cheap = select_model(
        &models,
        &RoutingMode::Automatic {
            required_capabilities: vec![ModelCapability::StructuredOutput],
            min_context_tokens: 8_000,
            max_cost_tier: None,
            prefer: RoutingPreference::LowestCost,
        },
        &all_grants,
        false,
        now,
    )
    .unwrap();
    assert_eq!(cheap.selected_model_id, "economy-fast");

    // Automatic Coding skips economy-fast and picks standard-coder
    let coding = select_model(
        &models,
        &RoutingMode::Automatic {
            required_capabilities: vec![ModelCapability::Coding],
            min_context_tokens: 16_000,
            max_cost_tier: None,
            prefer: RoutingPreference::LowestCost,
        },
        &all_grants,
        false,
        now,
    )
    .unwrap();
    assert_eq!(coding.selected_model_id, "standard-coder");

    // Automatic HighestQuality picks premium-reasoner
    let best = select_model(
        &models,
        &RoutingMode::Automatic {
            required_capabilities: vec![ModelCapability::Reasoning],
            min_context_tokens: 0,
            max_cost_tier: None,
            prefer: RoutingPreference::HighestQuality,
        },
        &all_grants,
        false,
        now,
    )
    .unwrap();
    assert_eq!(best.selected_model_id, "premium-reasoner");

    // Missing capability grant -> never selects ungranted model
    let limited_grants = grants_for(&["economy-fast"], now);
    let err = select_model(
        &models,
        &RoutingMode::Automatic {
            required_capabilities: vec![ModelCapability::Coding],
            min_context_tokens: 0,
            max_cost_tier: None,
            prefer: RoutingPreference::LowestCost,
        },
        &limited_grants,
        false,
        now,
    )
    .unwrap_err();
    assert_eq!(err.code(), "NO_ELIGIBLE_MODEL");
}

#[test]
fn fallback_forbids_silent_quality_downgrade_unless_allowed() {
    let now = test_now();
    let mut models = catalog();
    models[2].health = ModelHealthStatus::Unavailable; // premium-reasoner unavailable
    let all_grants = grants_for(&["economy-fast", "standard-coder", "premium-reasoner"], now);

    // allow_tier_downgrade = false -> fails closed with SILENT_DOWNGRADE_FORBIDDEN
    let err = select_model(
        &models,
        &RoutingMode::Fallback {
            primary_model_id: "premium-reasoner".into(),
            fallback_model_ids: vec!["standard-coder".into(), "economy-fast".into()],
            required_capabilities: vec![ModelCapability::Reasoning],
            allow_tier_downgrade: false,
        },
        &all_grants,
        false,
        now,
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::SilentDowngradeForbidden { .. }));
    assert_eq!(err.code(), "SILENT_DOWNGRADE_FORBIDDEN");
    assert!(!err.is_retryable());

    // allow_tier_downgrade = true -> falls back to standard-coder (matching Reasoning)
    let ok = select_model(
        &models,
        &RoutingMode::Fallback {
            primary_model_id: "premium-reasoner".into(),
            fallback_model_ids: vec!["economy-fast".into(), "standard-coder".into()],
            required_capabilities: vec![ModelCapability::Reasoning],
            allow_tier_downgrade: true,
        },
        &all_grants,
        false,
        now,
    )
    .unwrap();
    assert_eq!(ok.selected_model_id, "standard-coder");
    assert!(ok.fallback_used);
}

#[test]
fn budget_pressure_85_restricts_premium_only_when_capabilities_still_match() {
    let now = test_now();
    let models = catalog();
    let all_grants = grants_for(&["economy-fast", "standard-coder", "premium-reasoner"], now);

    let thresholds = BudgetPolicyThresholds::default();
    assert_eq!(
        evaluate_budget_pressure(69, Some(100), thresholds),
        BudgetPressureState::Normal
    );
    assert_eq!(
        evaluate_budget_pressure(70, Some(100), thresholds),
        BudgetPressureState::Warning
    );
    assert_eq!(
        evaluate_budget_pressure(85, Some(100), thresholds),
        BudgetPressureState::RestrictPremium
    );
    assert_eq!(
        evaluate_budget_pressure(100, Some(100), thresholds),
        BudgetPressureState::HardStop
    );

    // HighestQuality would normally pick premium-reasoner, but 85% pressure shifts to standard-coder
    let shifted = select_model(
        &models,
        &RoutingMode::Automatic {
            required_capabilities: vec![ModelCapability::Reasoning],
            min_context_tokens: 0,
            max_cost_tier: None,
            prefer: RoutingPreference::HighestQuality,
        },
        &all_grants,
        true,
        now,
    )
    .unwrap();
    assert_eq!(shifted.selected_model_id, "standard-coder");
    assert!(shifted.budget_tier_restricted);

    // LongContext is ONLY on premium-reasoner -> do NOT violate required_capabilities
    let kept = select_model(
        &models,
        &RoutingMode::Automatic {
            required_capabilities: vec![ModelCapability::LongContext],
            min_context_tokens: 0,
            max_cost_tier: None,
            prefer: RoutingPreference::HighestQuality,
        },
        &all_grants,
        true,
        now,
    )
    .unwrap();
    assert_eq!(kept.selected_model_id, "premium-reasoner");
    assert!(!kept.budget_tier_restricted);
}

#[test]
fn cache_key_includes_all_inputs_and_temperature_gate() {
    assert!(!is_cache_eligible(0, false, false));
    assert!(is_cache_eligible(0, true, false));
    assert!(is_cache_eligible(200, true, false));
    assert!(!is_cache_eligible(700, true, false));
    assert!(is_cache_eligible(700, true, true));

    let msgs = json!([{"role": "user", "content": "hello"}]);
    let tools = json!([{"name": "search", "args": {"b": 2, "a": 1}}]);
    let tools_reordered = json!([{"args": {"a": 1, "b": 2}, "name": "search"}]);

    let k_base = compute_llm_cache_key("mock", "m1", "v1", 0, &msgs, &tools, "ctx-1");
    let k_reordered =
        compute_llm_cache_key("mock", "m1", "v1", 0, &msgs, &tools_reordered, "ctx-1");
    assert_eq!(k_base, k_reordered, "canonical JSON key order must match");

    assert_ne!(
        k_base,
        compute_llm_cache_key("mock", "m1", "v2", 0, &msgs, &tools, "ctx-1")
    );
    assert_ne!(
        k_base,
        compute_llm_cache_key("mock", "m1", "v1", 100, &msgs, &tools, "ctx-1")
    );
    assert_ne!(
        k_base,
        compute_llm_cache_key(
            "mock",
            "m1",
            "v1",
            0,
            &json!([{"role": "user", "content": "hi"}]),
            &tools,
            "ctx-1"
        )
    );
    assert_ne!(
        k_base,
        compute_llm_cache_key("mock", "m1", "v1", 0, &msgs, &json!([]), "ctx-1")
    );
    assert_ne!(
        k_base,
        compute_llm_cache_key("mock", "m1", "v1", 0, &msgs, &tools, "ctx-2")
    );
}

proptest! {
    #[test]
    fn prop_router_never_selects_ungranted_or_unavailable_model(
        grant_economy in any::<bool>(),
        grant_standard in any::<bool>(),
        grant_premium in any::<bool>(),
        budget_pressure in any::<bool>(),
        unavail_idx in 0usize..4,
    ) {
        let now = test_now();
        let mut models = catalog();
        if unavail_idx < models.len() {
            models[unavail_idx].health = ModelHealthStatus::Unavailable;
        }
        let mut granted = Vec::new();
        if grant_economy { granted.push("economy-fast"); }
        if grant_standard { granted.push("standard-coder"); }
        if grant_premium { granted.push("premium-reasoner"); }
        let caps = grants_for(&granted, now);

        let res = select_model(
            &models,
            &RoutingMode::Automatic {
                required_capabilities: vec![],
                min_context_tokens: 0,
                max_cost_tier: None,
                prefer: RoutingPreference::LowestCost,
            },
            &caps,
            budget_pressure,
            now,
        );
        match res {
            Ok(dec) => {
                prop_assert!(granted.contains(&dec.selected_model_id.as_str()));
                let spec = models.iter().find(|m| m.model_id == dec.selected_model_id).unwrap();
                prop_assert_ne!(spec.health, ModelHealthStatus::Unavailable);
                prop_assert!(spec.enabled);
            }
            Err(CoreError::NoEligibleModel { .. }) => {}
            Err(other) => prop_assert!(false, "unexpected error: {other}"),
        }
    }
}
