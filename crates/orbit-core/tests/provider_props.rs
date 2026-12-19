use std::collections::HashSet;

use orbit_core::{
    builtin_provider_presets, resolve_provider_and_model, validate_provider_id,
    validate_provider_spec, Capability, ModelCapability, ModelCostTier, ModelHealthStatus,
    ModelSpec, ProviderAuthScheme, ProviderProtocol, WildcardPolicy,
};

#[test]
fn builtin_presets_cover_24_valid_unique_providers() {
    let presets = builtin_provider_presets();
    assert_eq!(presets.len(), 24, "expected 24 built-in provider presets");

    let mut ids = HashSet::new();
    let mut primary_envs = HashSet::new();
    for p in &presets {
        validate_provider_spec(p).expect("preset must be valid");
        assert!(p.builtin);
        assert!(p.enabled);
        assert!(
            ids.insert(p.provider_id.clone()),
            "duplicate id {}",
            p.provider_id
        );
        if let Some(first_env) = p.env_api_key_names.first() {
            assert!(
                primary_envs.insert(first_env.clone()),
                "duplicate primary env var {first_env}"
            );
        }
    }

    let anthropic = presets
        .iter()
        .find(|p| p.provider_id == "anthropic")
        .expect("anthropic preset");
    assert_eq!(anthropic.protocol, ProviderProtocol::AnthropicMessages);
    assert_eq!(
        anthropic.auth_scheme,
        ProviderAuthScheme::ApiKeyHeader {
            header_name: "x-api-key".to_string()
        }
    );

    let nvidia = presets
        .iter()
        .find(|p| p.provider_id == "nvidia")
        .expect("nvidia preset");
    assert_eq!(nvidia.quirks.clamp_zero_temp_to, Some(0.01));
    assert!(nvidia.quirks.disable_thinking_on_json);

    for local in ["ollama", "lmstudio", "vllm"] {
        let spec = presets.iter().find(|p| p.provider_id == local).unwrap();
        assert_eq!(spec.auth_scheme, ProviderAuthScheme::None);
    }
}

#[test]
fn provider_id_validation_rejects_invalid_ids() {
    assert!(validate_provider_id("openai").is_ok());
    assert!(validate_provider_id("azure_openai").is_ok());
    assert!(validate_provider_id("my-custom-1").is_ok());
    assert!(validate_provider_id("").is_err());
    assert!(validate_provider_id("OpenAI").is_err());
    assert!(validate_provider_id("bad/id").is_err());
    assert!(validate_provider_id("bad id").is_err());
}

#[test]
fn resolve_provider_and_model_handles_prefixes_families_and_fallbacks() {
    let presets = builtin_provider_presets();

    // 1. Explicit provider:model syntax including slashes and :free
    assert_eq!(
        resolve_provider_and_model("groq:openai/gpt-oss-120b", None, &presets),
        ("groq".to_string(), "openai/gpt-oss-120b".to_string())
    );
    assert_eq!(
        resolve_provider_and_model("openrouter:google/gemma-3-27b-it:free", None, &presets),
        (
            "openrouter".to_string(),
            "google/gemma-3-27b-it:free".to_string()
        )
    );
    assert_eq!(
        resolve_provider_and_model("anthropic:claude-sonnet-4-5", None, &presets),
        ("anthropic".to_string(), "claude-sonnet-4-5".to_string())
    );
    assert_eq!(
        resolve_provider_and_model("ollama:llama3.3", None, &presets),
        ("ollama".to_string(), "llama3.3".to_string())
    );

    // 2. Registered ModelSpec overrides inference and supports upstream_model_id
    let spec = ModelSpec {
        model_id: "fast-coder".to_string(),
        provider: "fireworks".to_string(),
        display_name: "Fast Coder".to_string(),
        capabilities: vec![ModelCapability::Coding],
        context_window_tokens: 128_000,
        cost_tier: ModelCostTier::Standard,
        input_nano_usd_per_token: 100,
        output_nano_usd_per_token: 200,
        expected_latency_ms: 400,
        health: ModelHealthStatus::Healthy,
        enabled: true,
        upstream_model_id: Some("accounts/fireworks/models/qwen3-coder".to_string()),
    };
    assert_eq!(
        resolve_provider_and_model("fast-coder", Some(&spec), &presets),
        (
            "fireworks".to_string(),
            "accounts/fireworks/models/qwen3-coder".to_string()
        )
    );

    // 3. Family inference
    assert_eq!(
        resolve_provider_and_model("claude-opus-4-5", None, &presets),
        ("anthropic".to_string(), "claude-opus-4-5".to_string())
    );
    assert_eq!(
        resolve_provider_and_model("gemini-2.5-pro", None, &presets),
        ("gemini".to_string(), "gemini-2.5-pro".to_string())
    );
    assert_eq!(
        resolve_provider_and_model("gpt-5", None, &presets),
        ("openai".to_string(), "gpt-5".to_string())
    );
    assert_eq!(
        resolve_provider_and_model("grok-3", None, &presets),
        ("xai".to_string(), "grok-3".to_string())
    );

    // 4. Unknown unprefixed model falls back to "default"
    assert_eq!(
        resolve_provider_and_model("nvidia/nemotron-3.5-bolt-e4b", None, &presets),
        (
            "default".to_string(),
            "nvidia/nemotron-3.5-bolt-e4b".to_string()
        )
    );
}

#[test]
fn capability_llm_allows_provider_prefixed_model_slugs() {
    assert!(Capability::llm("groq:openai/gpt-oss-120b", WildcardPolicy::Deny).is_ok());
    assert!(Capability::llm(
        "openrouter:meta-llama/llama-3.3-70b-instruct:free",
        WildcardPolicy::Deny
    )
    .is_ok());
}
