//! Pure multi-provider catalog, quirks, and model-to-provider resolution (`zero I/O`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::routing::ModelSpec;

/// Wire protocol spoken by an LLM provider endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    #[default]
    OpenAiCompatible,
    AnthropicMessages,
}

/// Outbound authentication header scheme for a provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderAuthScheme {
    #[default]
    Bearer,
    ApiKeyHeader {
        header_name: String,
    },
    None,
}

/// Provider-specific request normalization quirks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderQuirks {
    #[serde(default = "default_true")]
    pub force_stream_false: bool,
    #[serde(default)]
    pub clamp_zero_temp_to: Option<f64>,
    #[serde(default)]
    pub disable_thinking_on_json: bool,
    #[serde(default)]
    pub strip_sampling_params: bool,
    #[serde(default = "default_max_tokens_field")]
    pub max_tokens_field: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_max_tokens_field() -> Option<String> {
    Some("max_tokens".to_string())
}

impl Default for ProviderQuirks {
    fn default() -> Self {
        Self {
            force_stream_false: true,
            clamp_zero_temp_to: None,
            disable_thinking_on_json: false,
            strip_sampling_params: false,
            max_tokens_field: default_max_tokens_field(),
        }
    }
}

/// Declarative specification for a built-in or custom LLM provider.
///
/// Raw API keys are NEVER stored in `ProviderSpec`; credentials live strictly
/// in `SecretVault` / process environment variables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderSpec {
    pub provider_id: String,
    pub display_name: String,
    #[serde(default)]
    pub protocol: ProviderProtocol,
    pub base_url: String,
    #[serde(default)]
    pub env_api_key_names: Vec<String>,
    #[serde(default)]
    pub secret_prefixes: Vec<String>,
    #[serde(default)]
    pub auth_scheme: ProviderAuthScheme,
    #[serde(default)]
    pub default_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub quirks: ProviderQuirks,
    #[serde(default)]
    pub default_rpm: Option<u32>,
    #[serde(default)]
    pub default_tpm: Option<u32>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub builtin: bool,
}

/// Validates a provider identifier (`[a-z0-9_-]{1,64}`).
pub fn validate_provider_id(id: &str) -> Result<(), CoreError> {
    if id.is_empty() || id.len() > 64 {
        return Err(CoreError::InvalidIdentifier {
            reason: format!("provider_id '{id}' must be 1..=64 characters"),
        });
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(CoreError::InvalidIdentifier {
            reason: format!("provider_id '{id}' must contain only lowercase [a-z0-9_-]"),
        });
    }
    Ok(())
}

/// Validates a [`ProviderSpec`] before persistence or dispatch.
pub fn validate_provider_spec(spec: &ProviderSpec) -> Result<(), CoreError> {
    validate_provider_id(&spec.provider_id)?;
    if spec.display_name.trim().is_empty() {
        return Err(CoreError::InvalidIdentifier {
            reason: format!(
                "provider '{}' display_name cannot be empty",
                spec.provider_id
            ),
        });
    }
    let url = spec.base_url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(CoreError::InvalidIdentifier {
            reason: format!(
                "provider '{}' base_url '{url}' must start with http:// or https://",
                spec.provider_id
            ),
        });
    }
    if url.contains(char::is_whitespace) || url.contains('\0') {
        return Err(CoreError::InvalidIdentifier {
            reason: format!(
                "provider '{}' base_url contains invalid whitespace or null bytes",
                spec.provider_id
            ),
        });
    }
    if let ProviderAuthScheme::ApiKeyHeader { header_name } = &spec.auth_scheme {
        if header_name.trim().is_empty() || header_name.contains(char::is_whitespace) {
            return Err(CoreError::InvalidIdentifier {
                reason: format!(
                    "provider '{}' api_key_header header_name is invalid",
                    spec.provider_id
                ),
            });
        }
    }
    Ok(())
}

fn preset(
    provider_id: &str,
    display_name: &str,
    protocol: ProviderProtocol,
    base_url: &str,
    env_api_key_names: &[&str],
    secret_prefixes: &[&str],
    auth_scheme: ProviderAuthScheme,
) -> ProviderSpec {
    ProviderSpec {
        provider_id: provider_id.to_string(),
        display_name: display_name.to_string(),
        protocol,
        base_url: base_url.to_string(),
        env_api_key_names: env_api_key_names.iter().map(|s| (*s).to_string()).collect(),
        secret_prefixes: secret_prefixes.iter().map(|s| (*s).to_string()).collect(),
        auth_scheme,
        default_headers: BTreeMap::new(),
        quirks: ProviderQuirks::default(),
        default_rpm: None,
        default_tpm: None,
        enabled: true,
        builtin: true,
    }
}

/// Returns the 24 built-in ORBIT LLM provider presets.
#[must_use]
pub fn builtin_provider_presets() -> Vec<ProviderSpec> {
    let mut anthropic = preset(
        "anthropic",
        "Anthropic",
        ProviderProtocol::AnthropicMessages,
        "https://api.anthropic.com/v1",
        &["ANTHROPIC_API_KEY"],
        &["sk-ant-"],
        ProviderAuthScheme::ApiKeyHeader {
            header_name: "x-api-key".to_string(),
        },
    );
    anthropic
        .default_headers
        .insert("anthropic-version".to_string(), "2023-06-01".to_string());

    let mut nvidia = preset(
        "nvidia",
        "NVIDIA NIM",
        ProviderProtocol::OpenAiCompatible,
        "https://integrate.api.nvidia.com/v1",
        &["NVIDIA_API_KEY"],
        &["nvapi-"],
        ProviderAuthScheme::Bearer,
    );
    nvidia.quirks.clamp_zero_temp_to = Some(0.01);
    nvidia.quirks.disable_thinking_on_json = true;

    let mut openrouter = preset(
        "openrouter",
        "OpenRouter",
        ProviderProtocol::OpenAiCompatible,
        "https://openrouter.ai/api/v1",
        &["OPENROUTER_API_KEY"],
        &["sk-or-"],
        ProviderAuthScheme::Bearer,
    );
    openrouter
        .default_headers
        .insert("X-Title".to_string(), "ORBIT".to_string());

    vec![
        // Frontier & Major
        preset(
            "openai",
            "OpenAI",
            ProviderProtocol::OpenAiCompatible,
            "https://api.openai.com/v1",
            &["OPENAI_API_KEY"],
            &["sk-"],
            ProviderAuthScheme::Bearer,
        ),
        anthropic,
        preset(
            "gemini",
            "Google Gemini",
            ProviderProtocol::OpenAiCompatible,
            "https://generativelanguage.googleapis.com/v1beta/openai",
            &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            &["AIza"],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "xai",
            "xAI Grok",
            ProviderProtocol::OpenAiCompatible,
            "https://api.x.ai/v1",
            &["XAI_API_KEY"],
            &["xai-"],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "deepseek",
            "DeepSeek",
            ProviderProtocol::OpenAiCompatible,
            "https://api.deepseek.com/v1",
            &["DEEPSEEK_API_KEY"],
            &["sk-"],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "mistral",
            "Mistral AI",
            ProviderProtocol::OpenAiCompatible,
            "https://api.mistral.ai/v1",
            &["MISTRAL_API_KEY"],
            &[],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "cohere",
            "Cohere",
            ProviderProtocol::OpenAiCompatible,
            "https://api.cohere.ai/compatibility/v1",
            &["COHERE_API_KEY"],
            &[],
            ProviderAuthScheme::Bearer,
        ),
        // Fast Serverless & Free-Tier Ecosystem
        nvidia,
        openrouter,
        preset(
            "groq",
            "Groq",
            ProviderProtocol::OpenAiCompatible,
            "https://api.groq.com/openai/v1",
            &["GROQ_API_KEY"],
            &["gsk_"],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "cerebras",
            "Cerebras",
            ProviderProtocol::OpenAiCompatible,
            "https://api.cerebras.ai/v1",
            &["CEREBRAS_API_KEY"],
            &["csk-"],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "sambanova",
            "SambaNova",
            ProviderProtocol::OpenAiCompatible,
            "https://api.sambanova.ai/v1",
            &["SAMBANOVA_API_KEY"],
            &[],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "fireworks",
            "Fireworks AI",
            ProviderProtocol::OpenAiCompatible,
            "https://api.fireworks.ai/inference/v1",
            &["FIREWORKS_API_KEY"],
            &["fw_"],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "together",
            "Together AI",
            ProviderProtocol::OpenAiCompatible,
            "https://api.together.xyz/v1",
            &["TOGETHER_API_KEY"],
            &[],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "deepinfra",
            "DeepInfra",
            ProviderProtocol::OpenAiCompatible,
            "https://api.deepinfra.com/v1/openai",
            &["DEEPINFRA_API_KEY"],
            &[],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "perplexity",
            "Perplexity",
            ProviderProtocol::OpenAiCompatible,
            "https://api.perplexity.ai",
            &["PERPLEXITY_API_KEY"],
            &["pplx-"],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "huggingface",
            "Hugging Face Inference",
            ProviderProtocol::OpenAiCompatible,
            "https://router.huggingface.co/v1",
            &["HF_TOKEN", "HUGGINGFACE_API_KEY"],
            &["hf_"],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "moonshot",
            "Moonshot AI",
            ProviderProtocol::OpenAiCompatible,
            "https://api.moonshot.ai/v1",
            &["MOONSHOT_API_KEY"],
            &[],
            ProviderAuthScheme::Bearer,
        ),
        preset(
            "cloudflare",
            "Cloudflare Workers AI",
            ProviderProtocol::OpenAiCompatible,
            "https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1",
            &["CLOUDFLARE_API_TOKEN"],
            &[],
            ProviderAuthScheme::Bearer,
        ),
        // Enterprise Clouds
        preset(
            "azure_openai",
            "Azure OpenAI",
            ProviderProtocol::OpenAiCompatible,
            "https://{resource}.openai.azure.com/openai/v1",
            &["AZURE_OPENAI_API_KEY"],
            &[],
            ProviderAuthScheme::ApiKeyHeader {
                header_name: "api-key".to_string(),
            },
        ),
        preset(
            "bedrock",
            "AWS Bedrock",
            ProviderProtocol::OpenAiCompatible,
            "https://bedrock-runtime.{region}.amazonaws.com/openai/v1",
            &["AWS_BEARER_TOKEN_BEDROCK", "BEDROCK_API_KEY"],
            &[],
            ProviderAuthScheme::Bearer,
        ),
        // Local / Self-Hosted (Zero Key Required)
        preset(
            "ollama",
            "Ollama (Local)",
            ProviderProtocol::OpenAiCompatible,
            "http://127.0.0.1:11434/v1",
            &["OLLAMA_API_KEY"],
            &[],
            ProviderAuthScheme::None,
        ),
        preset(
            "lmstudio",
            "LM Studio (Local)",
            ProviderProtocol::OpenAiCompatible,
            "http://127.0.0.1:1234/v1",
            &["LMSTUDIO_API_KEY"],
            &[],
            ProviderAuthScheme::None,
        ),
        preset(
            "vllm",
            "vLLM (Local)",
            ProviderProtocol::OpenAiCompatible,
            "http://127.0.0.1:8000/v1",
            &["VLLM_API_KEY"],
            &[],
            ProviderAuthScheme::None,
        ),
    ]
}

/// Resolves `(provider_id, upstream_model_id)` from a requested model string,
/// optional registered [`ModelSpec`], and available enabled [`ProviderSpec`]s.
///
/// Resolution order:
/// 1. Registered `ModelSpec` with explicit non-empty `provider` (strips matching
///    `"<provider>:"` prefix from `model_id` if `upstream_model_id` is `None`).
/// 2. Explicit `"<provider_id>:<upstream_model>"` syntax when `<provider_id>` is
///    a valid provider ID (preserving slashes and trailing suffixes like `:free`).
/// 3. Well-known model family prefix inference (`claude-*`, `gemini-*`, `gpt-*`,
///    `o1*`/`o3*`/`o4*`, `grok-*`, `deepseek-*`, `mistral-*`/`codestral-*`,
///    `command-*`, `sonar*`) when that provider is enabled in `available_providers`.
/// 4. Fallback to `("default", requested_model)`.
#[must_use]
pub fn resolve_provider_and_model(
    requested_model: &str,
    registered_model: Option<&ModelSpec>,
    available_providers: &[ProviderSpec],
) -> (String, String) {
    if let Some(spec) = registered_model {
        let prov = spec.provider.trim();
        if !prov.is_empty() && prov != "default" {
            let upstream = spec.upstream_model_id.clone().unwrap_or_else(|| {
                let prefix = format!("{prov}:");
                spec.model_id
                    .strip_prefix(&prefix)
                    .unwrap_or(&spec.model_id)
                    .to_string()
            });
            return (prov.to_string(), upstream);
        }
    }

    if let Some((prefix, rest)) = requested_model.split_once(':') {
        if !rest.is_empty() && validate_provider_id(prefix).is_ok() {
            let known_or_custom = available_providers
                .iter()
                .any(|p| p.provider_id == prefix && p.enabled);
            if known_or_custom {
                return (prefix.to_string(), rest.to_string());
            }
        }
    }

    let lower = requested_model.to_ascii_lowercase();
    let inferred = if lower.starts_with("claude-") {
        Some("anthropic")
    } else if lower.starts_with("gemini-") {
        Some("gemini")
    } else if lower.starts_with("gpt-")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
    {
        Some("openai")
    } else if lower.starts_with("grok-") {
        Some("xai")
    } else if lower.starts_with("deepseek-") {
        Some("deepseek")
    } else if lower.starts_with("mistral-") || lower.starts_with("codestral-") {
        Some("mistral")
    } else if lower.starts_with("command-") {
        Some("cohere")
    } else if lower.starts_with("sonar") {
        Some("perplexity")
    } else if lower.starts_with("openrouter/")
        || lower.ends_with(":free")
        || lower.ends_with(":extended")
        || lower.ends_with(":nitro")
        || lower.ends_with(":floor")
        || lower.ends_with(":online")
    {
        Some("openrouter")
    } else {
        None
    };

    if let Some(pid) = inferred {
        if available_providers
            .iter()
            .any(|p| p.provider_id == pid && p.enabled)
        {
            return (pid.to_string(), requested_model.to_string());
        }
    }

    if let Some(spec) = registered_model {
        let upstream = spec
            .upstream_model_id
            .clone()
            .unwrap_or_else(|| requested_model.to_string());
        let prov = if spec.provider.trim().is_empty() {
            "default".to_string()
        } else {
            spec.provider.clone()
        };
        return (prov, upstream);
    }

    ("default".to_string(), requested_model.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_bare_openrouter_and_variant_slugs_without_prefix() {
        let providers = builtin_provider_presets();
        for slug in [
            "openrouter/free",
            "openrouter/auto",
            "recursive/flint-v1.1:free",
            "liquid/lfm-3-1.7b:free",
            "meta-llama/llama-3.3-70b-instruct:nitro",
            "anthropic/claude-3.5-sonnet:online",
        ] {
            let (prov, upstream) = resolve_provider_and_model(slug, None, &providers);
            assert_eq!(prov, "openrouter", "failed to resolve provider for {slug}");
            assert_eq!(
                upstream, slug,
                "upstream model id must stay intact for {slug}"
            );
        }

        // Explicit openrouter: prefix strips prefix while preserving openrouter/free upstream id
        let (prov, upstream) =
            resolve_provider_and_model("openrouter:openrouter/free", None, &providers);
        assert_eq!(prov, "openrouter");
        assert_eq!(upstream, "openrouter/free");
    }
}
