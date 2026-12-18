//! Fixed-point `NanoUsd` model pricing and normalized usage extraction (`TECHSTACK.md` Section 7).

use std::collections::HashMap;

use orbit_core::{CoreError, NanoUsd, UsageSource};
use serde::{Deserialize, Serialize};

/// Fixed-point pricing per 1,000,000 tokens in `NanoUsd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelRate {
    pub input_nano_usd_per_1m: u64,
    pub output_nano_usd_per_1m: u64,
}

/// Normalized LLM usage record emitted on every gateway call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedUsage {
    pub model: String,
    pub usage_source: UsageSource,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub cost_nano_usd: NanoUsd,
    pub latency_ms: u64,
    pub raw_usage: serde_json::Value,
}

/// Deterministic fixed-point pricing table (`f32`/`f64` never used in accounting).
#[derive(Debug, Clone)]
pub struct PricingTable {
    rates: HashMap<String, ModelRate>,
    default_rate: ModelRate,
}

impl Default for PricingTable {
    fn default() -> Self {
        let mut rates = HashMap::new();
        // $2.50 / 1M input, $10.00 / 1M output
        rates.insert(
            "gpt-4o".to_string(),
            ModelRate {
                input_nano_usd_per_1m: 2_500_000_000,
                output_nano_usd_per_1m: 10_000_000_000,
            },
        );
        // $0.15 / 1M input, $0.60 / 1M output
        rates.insert(
            "gpt-4o-mini".to_string(),
            ModelRate {
                input_nano_usd_per_1m: 150_000_000,
                output_nano_usd_per_1m: 600_000_000,
            },
        );
        // Deterministic test rate: $1,000 / 1M tokens -> 1_000_000 NanoUsd per 1k tokens -> 1_000 NanoUsd per token
        rates.insert(
            "mock-test".to_string(),
            ModelRate {
                input_nano_usd_per_1m: 1_000_000_000,
                output_nano_usd_per_1m: 1_000_000_000,
            },
        );
        Self {
            rates,
            default_rate: ModelRate {
                input_nano_usd_per_1m: 1_000_000_000,
                output_nano_usd_per_1m: 2_000_000_000,
            },
        }
    }
}

impl PricingTable {
    pub fn set_rate(&mut self, model: impl Into<String>, rate: ModelRate) {
        self.rates.insert(model.into(), rate);
    }

    #[must_use]
    pub fn rate_for(&self, model: &str) -> ModelRate {
        self.rates.get(model).copied().unwrap_or(self.default_rate)
    }

    /// Computes exact fixed-point `NanoUsd` cost using `u128` intermediate math.
    pub fn compute_cost(
        &self,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Result<NanoUsd, CoreError> {
        self.compute_cost_with_rate(self.rate_for(model), input_tokens, output_tokens)
    }

    /// Computes exact fixed-point `NanoUsd` cost using an explicit [`ModelRate`].
    pub fn compute_cost_with_rate(
        &self,
        rate: ModelRate,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Result<NanoUsd, CoreError> {
        let in_cost =
            (u128::from(input_tokens) * u128::from(rate.input_nano_usd_per_1m)) / 1_000_000;
        let out_cost =
            (u128::from(output_tokens) * u128::from(rate.output_nano_usd_per_1m)) / 1_000_000;
        let total = u64::try_from(in_cost + out_cost).map_err(|_| CoreError::BudgetOverflow {
            reason: "computed LLM cost overflowed u64".to_string(),
        })?;
        NanoUsd::try_from_u64(total)
    }

    /// Extracts normalized token counts and cost from an OpenAI-compatible JSON response,
    /// falling back to `UsageSource::Estimated` when the provider omits usage counts.
    pub fn extract_usage_with_fallback(
        &self,
        model: &str,
        response_json: &serde_json::Value,
        latency_ms: u64,
        fallback_input_tokens: u64,
    ) -> Result<NormalizedUsage, CoreError> {
        self.extract_usage_with_rate(
            model,
            None,
            response_json,
            latency_ms,
            fallback_input_tokens,
        )
    }

    /// Like [`Self::extract_usage_with_fallback`], using an optional registered per-model rate.
    pub fn extract_usage_with_rate(
        &self,
        model: &str,
        rate_override: Option<ModelRate>,
        response_json: &serde_json::Value,
        latency_ms: u64,
        fallback_input_tokens: u64,
    ) -> Result<NormalizedUsage, CoreError> {
        let rate = rate_override.unwrap_or_else(|| self.rate_for(model));
        let raw_usage = response_json
            .get("usage")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));

        let measured_in = raw_usage
            .get("prompt_tokens")
            .or_else(|| raw_usage.get("input_tokens"))
            .and_then(|v| v.as_u64());
        let measured_out = raw_usage
            .get("completion_tokens")
            .or_else(|| raw_usage.get("output_tokens"))
            .and_then(|v| v.as_u64());

        let (usage_source, input_tokens, output_tokens) = match (measured_in, measured_out) {
            (Some(i), Some(o)) => (UsageSource::Measured, i, o),
            _ => {
                let est_out = response_json
                    .pointer("/choices/0/message/content")
                    .and_then(|v| v.as_str())
                    .map(|s| ((s.len() as u64) / 4).max(1))
                    .unwrap_or(1);
                (
                    UsageSource::Estimated,
                    fallback_input_tokens.max(1),
                    est_out,
                )
            }
        };

        let cached_input_tokens = raw_usage
            .get("prompt_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        let cost_nano_usd = self.compute_cost_with_rate(rate, input_tokens, output_tokens)?;

        Ok(NormalizedUsage {
            model: model.to_string(),
            usage_source,
            input_tokens,
            output_tokens,
            cached_input_tokens,
            cost_nano_usd,
            latency_ms,
            raw_usage,
        })
    }

    /// Extracts normalized token counts and cost from an OpenAI-compatible JSON response.
    pub fn extract_usage(
        &self,
        model: &str,
        response_json: &serde_json::Value,
        latency_ms: u64,
    ) -> Result<NormalizedUsage, CoreError> {
        self.extract_usage_with_fallback(model, response_json, latency_ms, 1)
    }
}
