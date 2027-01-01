//! ORBIT Mandatory LLM Syscall Gateway, Secret Vault, TPM/RPM Shaper & Loop Breaker.

pub mod anthropic;
pub mod breaker;
pub mod compaction;
pub mod context_builder;
pub mod health;
pub mod lru_cache;
pub mod planner;
pub mod pricing;
pub mod proxy;
pub mod shaper;
pub mod singleflight;
pub mod streaming;
pub mod tool_gateway;
pub mod vault;
pub mod verifier;

pub use breaker::{CircuitBreakerTripped, LoopCircuitBreaker, VelocityWatchdog};
pub use compaction::{
    apply_compaction_to_openai_messages, compact_messages_with_artifacts, openai_messages_to_core,
};
pub use context_builder::ContextBuilderService;
pub use health::{
    CooldownNotificationPublisher, DispatchGuard, InflightSlotGuard, ProbeLease,
    ProviderHealthRegistry, ProviderHealthSnapshot,
};
pub use lru_cache::{BoundedLruCache, LruCacheStats};
pub use planner::PlanningEngine;
pub use pricing::{ModelRate, NormalizedUsage, PricingTable};
pub use proxy::{
    resolve_provider_env, vault_master_key_from_env, BudgetCoordinator, GatewayConfig,
    GatewayError, LlmGateway, LlmProxyRequest, LlmProxyResponse, LlmStreamResponse,
    ProjectDispatchContext,
};
pub use shaper::{RateLimitConfig, RateLimitShaper};
pub use singleflight::{SingleFlight, SingleFlightOutcome, SingleFlightStats};
pub use streaming::{synthesize_openai_sse_frames, SseTeeAccumulator, MAX_SSE_FRAME_BYTES};
pub use tool_gateway::{
    compute_tool_definition_digest, ToolGateway, ToolGatewayConfig, ToolInvokeInput,
};
pub use vault::SecretVault;
pub use verifier::VerificationEngine;

/// Extracts a clean JSON object string from an OpenAI/NIM chat completion response,
/// handling null/reasoning-exhausted `content`, `<think>...</think>` blocks, markdown
/// code fences, and surrounding prose.
pub fn extract_llm_json_str(resp_body: &serde_json::Value) -> Result<String, String> {
    let msg = resp_body.pointer("/choices/0/message");
    let finish_reason = resp_body
        .pointer("/choices/0/finish_reason")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let has_reasoning = msg
        .and_then(|m| m.get("reasoning_content"))
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());

    let content_val = msg.and_then(|m| m.get("content"));
    let raw = match content_val {
        Some(v) if v.is_object() => {
            return serde_json::to_string(v).map_err(|e| e.to_string());
        }
        Some(v) if v.is_string() => v.as_str().unwrap_or_default().to_string(),
        Some(v) if v.is_null() => {
            return Err(format!(
                "choices[0].message.content is null (finish_reason={finish_reason}, reasoning_content={})",
                if has_reasoning { "present" } else { "absent" }
            ));
        }
        _ => {
            return Err(format!(
                "response missing choices[0].message.content (finish_reason={finish_reason})"
            ));
        }
    };

    if raw.trim().is_empty() {
        return Err(format!(
            "choices[0].message.content is empty (finish_reason={finish_reason}, reasoning_content={})",
            if has_reasoning { "present" } else { "absent" }
        ));
    }

    extract_balanced_json_object(&raw).ok_or_else(|| {
        format!(
            "no valid JSON object found in choices[0].message.content (finish_reason={finish_reason})"
        )
    })
}

/// Returns `true` when `choices[0].finish_reason` indicates token truncation (`"length"`).
pub fn is_finish_reason_length(resp_body: &serde_json::Value) -> bool {
    resp_body
        .pointer("/choices/0/finish_reason")
        .and_then(|v| v.as_str())
        == Some("length")
}

fn strip_think_and_fences(raw: &str) -> String {
    let mut s = raw.to_string();
    // Strip all <think>...</think> blocks (case-insensitive via lowercased search)
    loop {
        let lower = s.to_ascii_lowercase();
        let Some(start) = lower.find("<think>") else {
            break;
        };
        if let Some(rel_end) = lower[start + 7..].find("</think>") {
            let end = start + 7 + rel_end + 8;
            s.replace_range(start..end, "");
        } else {
            s.truncate(start);
            break;
        }
    }
    let trimmed = s.trim();
    if let Some(rest) = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```JSON"))
        .or_else(|| trimmed.strip_prefix("```"))
    {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim().to_string();
        }
        return rest.trim().to_string();
    }
    trimmed.to_string()
}

fn extract_balanced_json_object(raw: &str) -> Option<String> {
    let cleaned = strip_think_and_fences(raw);
    let start = cleaned.find('{')?;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;

    for (offset, ch) in cleaned[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let end = start + offset + ch.len_utf8();
                    return Some(cleaned[start..end].to_string());
                }
            }
            _ => {}
        }
    }
    None
}
