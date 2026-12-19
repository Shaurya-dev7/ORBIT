//! Pure Model Catalog, Policy-Driven Model Router, Budget Pressure Tiers,
//! and Safe Exact-Key LLM Cache Rules (`CAP-012`, Step 4.1).
//!
//! Zero I/O and zero system-clock dependencies.

use std::cmp::Reverse;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::capability::{Capability, CapabilitySet, WildcardPolicy};
use crate::error::CoreError;
use crate::ids::ContentDigest;

/// Functional capabilities advertised by a registered model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCapability {
    Reasoning,
    Coding,
    ToolCalling,
    StructuredOutput,
    LongContext,
    FastCheap,
}

/// Cost/quality tier used for budget pressure throttling and downgrade guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCostTier {
    Economy,
    Standard,
    Premium,
}

/// Runtime health status of a registered model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelHealthStatus {
    #[default]
    Healthy,
    Degraded,
    Unavailable,
}

/// Registered model catalog entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub model_id: String,
    pub provider: String,
    pub display_name: String,
    pub capabilities: Vec<ModelCapability>,
    pub context_window_tokens: u32,
    pub cost_tier: ModelCostTier,
    pub input_nano_usd_per_token: u64,
    pub output_nano_usd_per_token: u64,
    pub expected_latency_ms: u32,
    pub health: ModelHealthStatus,
    pub enabled: bool,
    #[serde(default)]
    pub upstream_model_id: Option<String>,
}

/// Optimization objective for [`RoutingMode::Automatic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingPreference {
    #[default]
    LowestCost,
    LowestLatency,
    HighestQuality,
}

/// Policy-driven model selection mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RoutingMode {
    Fixed {
        model_id: String,
    },
    Automatic {
        #[serde(default)]
        required_capabilities: Vec<ModelCapability>,
        #[serde(default)]
        min_context_tokens: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_cost_tier: Option<ModelCostTier>,
        #[serde(default)]
        prefer: RoutingPreference,
    },
    Fallback {
        primary_model_id: String,
        #[serde(default)]
        fallback_model_ids: Vec<String>,
        #[serde(default)]
        required_capabilities: Vec<ModelCapability>,
        #[serde(default)]
        allow_tier_downgrade: bool,
    },
}

/// Audit entry explaining why a candidate model was skipped during routing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedModelReason {
    pub model_id: String,
    pub reason: String,
}

/// Deterministic routing output returned by [`select_model`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingDecision {
    pub selected_model_id: String,
    pub provider: String,
    pub cost_tier: ModelCostTier,
    pub fallback_used: bool,
    pub budget_tier_restricted: bool,
    pub reason: String,
    pub skipped_models: Vec<SkippedModelReason>,
    pub candidate_chain: Vec<String>,
}

/// Configurable budget consumption percentage thresholds (`70%` / `85%` / `100%`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetPolicyThresholds {
    pub warn_pct: u8,
    pub restrict_premium_pct: u8,
    pub hard_stop_pct: u8,
}

impl Default for BudgetPolicyThresholds {
    fn default() -> Self {
        Self {
            warn_pct: 70,
            restrict_premium_pct: 85,
            hard_stop_pct: 100,
        }
    }
}

/// Current budget pressure tier computed by [`evaluate_budget_pressure`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetPressureState {
    Normal,
    Warning,
    RestrictPremium,
    HardStop,
}

/// Evaluates budget pressure deterministically from spent vs. limit nano-USD.
#[must_use]
pub fn evaluate_budget_pressure(
    spent_nano_usd: u64,
    limit_nano_usd: Option<u64>,
    thresholds: BudgetPolicyThresholds,
) -> BudgetPressureState {
    let Some(limit) = limit_nano_usd else {
        return BudgetPressureState::Normal;
    };
    if limit == 0 || spent_nano_usd >= limit {
        return BudgetPressureState::HardStop;
    }
    let pct_u128 = (u128::from(spent_nano_usd) * 100) / u128::from(limit);
    let pct = u8::try_from(pct_u128.min(100)).unwrap_or(100);
    if pct >= thresholds.hard_stop_pct {
        BudgetPressureState::HardStop
    } else if pct >= thresholds.restrict_premium_pct {
        BudgetPressureState::RestrictPremium
    } else if pct >= thresholds.warn_pct {
        BudgetPressureState::Warning
    } else {
        BudgetPressureState::Normal
    }
}

fn has_all_capabilities(spec: &ModelSpec, required: &[ModelCapability]) -> bool {
    required.iter().all(|req| spec.capabilities.contains(req))
}

fn is_model_permitted(
    spec: &ModelSpec,
    permitted_models: &CapabilitySet,
    now: OffsetDateTime,
) -> Result<bool, CoreError> {
    let cap = Capability::llm(&spec.model_id, WildcardPolicy::Deny)?;
    Ok(permitted_models.authorize(&cap, now).is_allowed())
}

/// Selects an eligible model according to `policy`, active capability grants,
/// health, and budget pressure without ever silently downgrading quality.
pub fn select_model(
    models: &[ModelSpec],
    policy: &RoutingMode,
    permitted_models: &CapabilitySet,
    budget_pressure_restrict_premium: bool,
    now: OffsetDateTime,
) -> Result<RoutingDecision, CoreError> {
    match policy {
        RoutingMode::Fixed { model_id } => {
            let spec = models
                .iter()
                .find(|m| m.model_id == *model_id)
                .ok_or_else(|| CoreError::ModelNotFound {
                    model_id: model_id.clone(),
                })?;
            if !spec.enabled {
                return Err(CoreError::NoEligibleModel {
                    reason: format!("fixed model '{model_id}' is disabled"),
                });
            }
            if spec.health == ModelHealthStatus::Unavailable {
                return Err(CoreError::NoEligibleModel {
                    reason: format!("fixed model '{model_id}' is unavailable"),
                });
            }
            if !is_model_permitted(spec, permitted_models, now)? {
                return Err(CoreError::CapabilityDenied {
                    reason: format!("task lacks llm capability for fixed model '{model_id}'"),
                });
            }
            Ok(RoutingDecision {
                selected_model_id: spec.model_id.clone(),
                provider: spec.provider.clone(),
                cost_tier: spec.cost_tier,
                fallback_used: false,
                budget_tier_restricted: false,
                reason: format!("fixed model '{model_id}' selected"),
                skipped_models: Vec::new(),
                candidate_chain: vec![spec.model_id.clone()],
            })
        }

        RoutingMode::Automatic {
            required_capabilities,
            min_context_tokens,
            max_cost_tier,
            prefer,
        } => {
            let mut skipped = Vec::new();
            let mut eligible: Vec<&ModelSpec> = Vec::new();

            for m in models {
                if !m.enabled {
                    skipped.push(SkippedModelReason {
                        model_id: m.model_id.clone(),
                        reason: "disabled".to_string(),
                    });
                    continue;
                }
                if m.health == ModelHealthStatus::Unavailable {
                    skipped.push(SkippedModelReason {
                        model_id: m.model_id.clone(),
                        reason: "unavailable".to_string(),
                    });
                    continue;
                }
                if m.context_window_tokens < *min_context_tokens {
                    skipped.push(SkippedModelReason {
                        model_id: m.model_id.clone(),
                        reason: format!(
                            "context window {} < required {}",
                            m.context_window_tokens, min_context_tokens
                        ),
                    });
                    continue;
                }
                if !has_all_capabilities(m, required_capabilities) {
                    skipped.push(SkippedModelReason {
                        model_id: m.model_id.clone(),
                        reason: "missing_required_capabilities".to_string(),
                    });
                    continue;
                }
                if let Some(max_t) = max_cost_tier {
                    if m.cost_tier > *max_t {
                        skipped.push(SkippedModelReason {
                            model_id: m.model_id.clone(),
                            reason: "exceeds_max_cost_tier".to_string(),
                        });
                        continue;
                    }
                }
                if !is_model_permitted(m, permitted_models, now)? {
                    skipped.push(SkippedModelReason {
                        model_id: m.model_id.clone(),
                        reason: "capability_denied".to_string(),
                    });
                    continue;
                }
                eligible.push(m);
            }

            let mut budget_tier_restricted = false;
            if budget_pressure_restrict_premium {
                let has_non_premium = eligible
                    .iter()
                    .any(|m| m.cost_tier < ModelCostTier::Premium);
                if has_non_premium {
                    budget_tier_restricted = true;
                    eligible.retain(|m| {
                        if m.cost_tier == ModelCostTier::Premium {
                            skipped.push(SkippedModelReason {
                                model_id: m.model_id.clone(),
                                reason: "budget_pressure_restrict_premium".to_string(),
                            });
                            false
                        } else {
                            true
                        }
                    });
                }
            }

            if eligible.is_empty() {
                return Err(CoreError::NoEligibleModel {
                    reason: "no registered model matched capabilities, grants, and health"
                        .to_string(),
                });
            }

            eligible.sort_by(|a, b| {
                let a_deg = u8::from(a.health == ModelHealthStatus::Degraded);
                let b_deg = u8::from(b.health == ModelHealthStatus::Degraded);
                let a_cost = a
                    .input_nano_usd_per_token
                    .saturating_add(a.output_nano_usd_per_token);
                let b_cost = b
                    .input_nano_usd_per_token
                    .saturating_add(b.output_nano_usd_per_token);

                a_deg.cmp(&b_deg).then_with(|| match prefer {
                    RoutingPreference::LowestCost => a_cost
                        .cmp(&b_cost)
                        .then(a.cost_tier.cmp(&b.cost_tier))
                        .then(a.expected_latency_ms.cmp(&b.expected_latency_ms))
                        .then_with(|| a.model_id.cmp(&b.model_id)),
                    RoutingPreference::LowestLatency => a
                        .expected_latency_ms
                        .cmp(&b.expected_latency_ms)
                        .then(a_cost.cmp(&b_cost))
                        .then_with(|| a.model_id.cmp(&b.model_id)),
                    RoutingPreference::HighestQuality => Reverse(a.cost_tier)
                        .cmp(&Reverse(b.cost_tier))
                        .then(
                            Reverse(a.context_window_tokens).cmp(&Reverse(b.context_window_tokens)),
                        )
                        .then(a_cost.cmp(&b_cost))
                        .then_with(|| a.model_id.cmp(&b.model_id)),
                })
            });

            let best = eligible[0];
            let reason = if budget_tier_restricted {
                format!(
                    "automatic ({prefer:?}) selected '{}' under >=85% budget pressure",
                    best.model_id
                )
            } else {
                format!("automatic ({prefer:?}) selected '{}'", best.model_id)
            };

            Ok(RoutingDecision {
                selected_model_id: best.model_id.clone(),
                provider: best.provider.clone(),
                cost_tier: best.cost_tier,
                fallback_used: false,
                budget_tier_restricted,
                reason,
                skipped_models: skipped,
                candidate_chain: eligible.into_iter().map(|m| m.model_id.clone()).collect(),
            })
        }

        RoutingMode::Fallback {
            primary_model_id,
            fallback_model_ids,
            required_capabilities,
            allow_tier_downgrade,
        } => {
            let primary = models
                .iter()
                .find(|m| m.model_id == *primary_model_id)
                .ok_or_else(|| CoreError::ModelNotFound {
                    model_id: primary_model_id.clone(),
                })?;

            let mut skipped = Vec::new();
            let mut chain: Vec<&ModelSpec> = Vec::new();
            let mut downgrade_violation: Option<String> = None;

            let primary_ok = primary.enabled
                && primary.health != ModelHealthStatus::Unavailable
                && has_all_capabilities(primary, required_capabilities)
                && is_model_permitted(primary, permitted_models, now)?;

            if primary_ok {
                chain.push(primary);
            } else {
                skipped.push(SkippedModelReason {
                    model_id: primary.model_id.clone(),
                    reason: if !primary.enabled {
                        "disabled".to_string()
                    } else if primary.health == ModelHealthStatus::Unavailable {
                        "unavailable".to_string()
                    } else if !has_all_capabilities(primary, required_capabilities) {
                        "missing_required_capabilities".to_string()
                    } else {
                        "capability_denied".to_string()
                    },
                });
            }

            for fb_id in fallback_model_ids {
                if fb_id == primary_model_id {
                    continue;
                }
                let Some(fb) = models.iter().find(|m| m.model_id == *fb_id) else {
                    skipped.push(SkippedModelReason {
                        model_id: fb_id.clone(),
                        reason: "not_registered".to_string(),
                    });
                    continue;
                };
                if !allow_tier_downgrade && fb.cost_tier < primary.cost_tier {
                    if downgrade_violation.is_none() {
                        downgrade_violation = Some(fb.model_id.clone());
                    }
                    skipped.push(SkippedModelReason {
                        model_id: fb.model_id.clone(),
                        reason: "silent_downgrade_forbidden".to_string(),
                    });
                    continue;
                }
                if !fb.enabled || fb.health == ModelHealthStatus::Unavailable {
                    skipped.push(SkippedModelReason {
                        model_id: fb.model_id.clone(),
                        reason: if !fb.enabled {
                            "disabled"
                        } else {
                            "unavailable"
                        }
                        .to_string(),
                    });
                    continue;
                }
                if !has_all_capabilities(fb, required_capabilities) {
                    skipped.push(SkippedModelReason {
                        model_id: fb.model_id.clone(),
                        reason: "missing_required_capabilities".to_string(),
                    });
                    continue;
                }
                if !is_model_permitted(fb, permitted_models, now)? {
                    skipped.push(SkippedModelReason {
                        model_id: fb.model_id.clone(),
                        reason: "capability_denied".to_string(),
                    });
                    continue;
                }
                chain.push(fb);
            }

            if chain.is_empty() {
                if let Some(candidate) = downgrade_violation {
                    return Err(CoreError::SilentDowngradeForbidden {
                        primary: primary_model_id.clone(),
                        candidate,
                    });
                }
                return Err(CoreError::NoEligibleModel {
                    reason: format!(
                        "primary '{primary_model_id}' and all fallback candidates ineligible"
                    ),
                });
            }

            let selected = chain[0];
            let fallback_used = selected.model_id != *primary_model_id;
            Ok(RoutingDecision {
                selected_model_id: selected.model_id.clone(),
                provider: selected.provider.clone(),
                cost_tier: selected.cost_tier,
                fallback_used,
                budget_tier_restricted: false,
                reason: if fallback_used {
                    format!(
                        "primary '{}' unavailable; fell back to '{}'",
                        primary_model_id, selected.model_id
                    )
                } else {
                    format!("primary '{}' selected", selected.model_id)
                },
                skipped_models: skipped,
                candidate_chain: chain.into_iter().map(|m| m.model_id.clone()).collect(),
            })
        }
    }
}

/// Returns `true` only when caching is explicitly opted-in AND the request is deterministic
/// (low temperature `<= 0.2`, or explicitly forced).
#[must_use]
pub const fn is_cache_eligible(
    temperature_milli: u32,
    opt_in_cache: bool,
    force_cache: bool,
) -> bool {
    opt_in_cache && (force_cache || temperature_milli <= 200)
}

/// Computes a deterministic SHA-256 exact cache key over ALL safety-critical request inputs.
///
/// Changing any single parameter (provider, model, version, temperature, messages, tools, or
/// context digest) produces a distinct `ContentDigest`.
#[must_use]
pub fn compute_llm_cache_key(
    provider: &str,
    model_id: &str,
    model_version: &str,
    temperature_milli: u32,
    messages_canonical_json: &Value,
    tools_canonical_json: &Value,
    context_digest: &str,
) -> ContentDigest {
    let msg_canon = canonical_json_string(messages_canonical_json);
    let tools_canon = canonical_json_string(tools_canonical_json);

    let mut buf = Vec::with_capacity(256 + msg_canon.len() + tools_canon.len());
    for part in [
        provider.as_bytes(),
        model_id.as_bytes(),
        model_version.as_bytes(),
        &temperature_milli.to_be_bytes(),
        msg_canon.as_bytes(),
        tools_canon.as_bytes(),
        context_digest.as_bytes(),
    ] {
        buf.extend_from_slice(&(part.len() as u64).to_be_bytes());
        buf.extend_from_slice(part);
    }

    let hex = sha256_hex(&buf);
    ContentDigest::new(hex).expect("sha256_hex always returns 64 lowercase hex chars")
}

fn canonical_json_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(canonical_json_string).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let entries: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    let ks = serde_json::to_string(k).unwrap_or_default();
                    let vs = canonical_json_string(&map[k]);
                    format!("{ks}:{vs}")
                })
                .collect();
            format!("{{{}}}", entries.join(","))
        }
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 (zero external crate dependencies inside `orbit-core`).
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in w[..16].iter_mut().enumerate() {
            let b = &chunk[i * 4..i * 4 + 4];
            *word = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(out, "{word:08x}");
    }
    out
}
