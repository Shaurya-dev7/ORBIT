//! Verification engine domain rules (`CAP-012` Step 4.3, Phase U1).
//!
//! Pure, deterministic evaluation of structured verification checks (`JsonSchema`,
//! `RequiredKeywords`, `NumericRange`, `InventoryGrounding`, `AtomicClaims`) and verdict
//! resolution honoring `INV-05` (`OUTCOME_UNKNOWN` blocks automatic replanning and
//! escalates to human review).

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::ids::ContextBundleId;
use crate::routing::{ModelCapability, ModelHealthStatus, ModelSpec, RoutingMode};

/// Declarative verification check specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VerificationCheckSpec {
    JsonSchema {
        schema: serde_json::Value,
    },
    RequiredKeywords {
        #[serde(default)]
        must_contain: Vec<String>,
        #[serde(default)]
        must_not_contain: Vec<String>,
        #[serde(default)]
        case_sensitive: bool,
    },
    NumericRange {
        json_pointer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
    },
    LlmJudge {
        routing_mode: RoutingMode,
        rubric: String,
        #[serde(default)]
        acceptance_criteria: Vec<String>,
        #[serde(default = "default_min_score")]
        min_score: u8,
        #[serde(default)]
        enforce_cross_family: bool,
        #[serde(default)]
        strict_cross_family: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        producer_model_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        small_verifier_model_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence_context_bundle_id: Option<ContextBundleId>,
    },
    InventoryGrounding {
        #[serde(default)]
        allowed_identifiers: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern_regex: Option<String>,
        #[serde(default = "default_true")]
        forbid_unlisted: bool,
        #[serde(default)]
        max_unlisted: usize,
    },
    AtomicClaims {
        routing_mode: RoutingMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        producer_model_id: Option<String>,
        #[serde(default = "default_true")]
        enforce_cross_family: bool,
        #[serde(default)]
        strict_cross_family: bool,
        evidence_context_bundle_id: ContextBundleId,
        #[serde(default = "default_max_claims")]
        max_claims: usize,
        #[serde(default = "default_min_supported_ratio")]
        min_supported_ratio: f64,
        #[serde(default = "default_true")]
        fail_on_contradiction: bool,
        #[serde(default = "default_true")]
        allow_labeled_estimates: bool,
        #[serde(default)]
        strict_numeric_grounding: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        small_verifier_model_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_rubric: Option<String>,
    },
}

const fn default_min_score() -> u8 {
    70
}

const fn default_true() -> bool {
    true
}

const fn default_max_claims() -> usize {
    24
}

const fn default_min_supported_ratio() -> f64 {
    1.0
}

/// Policy action taken when one or more verification checks fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationFailureAction {
    #[default]
    Fail,
    TriggerReplan,
    RetryWithFeedback,
    EscalateHuman,
}

/// Complete verification policy for a task or execution plan output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerificationPolicy {
    pub checks: Vec<VerificationCheckSpec>,
    #[serde(default)]
    pub on_failure: VerificationFailureAction,
    #[serde(default = "default_max_remediations")]
    pub max_remediations: u32,
}

const fn default_max_remediations() -> u32 {
    1
}

/// Entailment status for an atomic factual claim evaluated against closed-world evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimEntailmentStatus {
    Supported,
    Unsupported,
    Contradicted,
    LabeledEstimate,
}

/// Structured verdict for a single atomic claim extracted from `target_output`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtomicClaimVerdict {
    pub claim_id: String,
    pub claim_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_quote: Option<String>,
    pub status: ClaimEntailmentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub witness_source_id: Option<String>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_resolved: Option<u8>,
}

/// Telemetry summarizing how claims/checks flowed across the 3-tier verification cascade.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCascadeSummary {
    #[serde(default)]
    pub tier1_verified: usize,
    #[serde(default)]
    pub tier1_rejected: usize,
    #[serde(default)]
    pub tier2_resolved: usize,
    #[serde(default)]
    pub tier3_judge_attempts: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_judges_tried: Vec<String>,
}

/// Bounded authoritative evidence slice keyed by source identifier (`[SRC-01]`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceSourceSlice {
    pub source_id: String,
    pub content: String,
}

/// Deterministic Tier 1 classification for a claim evaluated without an LLM judge call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeterministicCheckStatus {
    VerifiedExact,
    ContradictedOrMissing,
    NeedsModelVerification,
}

/// Output of [`verify_claim_deterministically`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeterministicClaimCheck {
    pub claim_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub witness_source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_quote: Option<String>,
    pub status: DeterministicCheckStatus,
    pub reason: String,
}

/// Aggregates [`VerificationCascadeSummary`] across multiple check outcomes.
#[must_use]
pub fn aggregate_cascade_summaries(
    outcomes: &[VerificationCheckOutcome],
) -> Option<VerificationCascadeSummary> {
    let mut combined = VerificationCascadeSummary::default();
    let mut any = false;
    for outcome in outcomes {
        if let Some(cs) = &outcome.cascade_summary {
            any = true;
            combined.tier1_verified = combined.tier1_verified.saturating_add(cs.tier1_verified);
            combined.tier1_rejected = combined.tier1_rejected.saturating_add(cs.tier1_rejected);
            combined.tier2_resolved = combined.tier2_resolved.saturating_add(cs.tier2_resolved);
            combined.tier3_judge_attempts = combined
                .tier3_judge_attempts
                .saturating_add(cs.tier3_judge_attempts);
            for j in &cs.fallback_judges_tried {
                if !combined.fallback_judges_tried.contains(j) {
                    combined.fallback_judges_tried.push(j.clone());
                }
            }
        }
    }
    any.then_some(combined)
}

/// Contract-bounded surgical repair directive preserving verified claims while targeting
/// only unsupported or contradicted spans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurgicalRepairDirective {
    #[serde(default)]
    pub preserve_claims: Vec<String>,
    #[serde(default)]
    pub repair_claims: Vec<AtomicClaimVerdict>,
    pub instructions: String,
}

/// Result of evaluating a single verification check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCheckOutcome {
    pub check_index: usize,
    pub kind: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<u8>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<AtomicClaimVerdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cascade_summary: Option<VerificationCascadeSummary>,
}

fn plain_outcome(
    check_index: usize,
    kind: &str,
    passed: bool,
    score: Option<u8>,
    detail: String,
) -> VerificationCheckOutcome {
    VerificationCheckOutcome {
        check_index,
        kind: kind.to_string(),
        passed,
        score,
        detail,
        claims: Vec::new(),
        cascade_summary: None,
    }
}

/// Final verdict produced by the Verification Engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationVerdict {
    Passed,
    Failed,
    RemediateReplan,
    RetryTaskWithFeedback,
    EscalatedForHuman,
}

/// Evaluates a single deterministic check (`JsonSchema`, `RequiredKeywords`, or `NumericRange`).
///
/// For `LlmJudge`, returns a placeholder outcome indicating external gateway evaluation is required.
#[must_use]
pub fn evaluate_deterministic_check(
    check_index: usize,
    spec: &VerificationCheckSpec,
    output_json: &serde_json::Value,
) -> VerificationCheckOutcome {
    match spec {
        VerificationCheckSpec::JsonSchema { schema } => {
            match validate_json_against_schema(output_json, schema) {
                Ok(()) => plain_outcome(
                    check_index,
                    "json_schema",
                    true,
                    None,
                    "json_schema check passed".to_string(),
                ),
                Err(reason) => plain_outcome(check_index, "json_schema", false, None, reason),
            }
        }
        VerificationCheckSpec::RequiredKeywords {
            must_contain,
            must_not_contain,
            case_sensitive,
        } => {
            let text = serde_json::to_string(output_json).unwrap_or_default();
            let hay = if *case_sensitive {
                text
            } else {
                text.to_lowercase()
            };
            for kw in must_contain {
                let needle = if *case_sensitive {
                    kw.clone()
                } else {
                    kw.to_lowercase()
                };
                if !hay.contains(&needle) {
                    return plain_outcome(
                        check_index,
                        "required_keywords",
                        false,
                        None,
                        format!("missing required keyword '{kw}'"),
                    );
                }
            }
            for kw in must_not_contain {
                let needle = if *case_sensitive {
                    kw.clone()
                } else {
                    kw.to_lowercase()
                };
                if hay.contains(&needle) {
                    return plain_outcome(
                        check_index,
                        "required_keywords",
                        false,
                        None,
                        format!("forbidden keyword '{kw}' present"),
                    );
                }
            }
            plain_outcome(
                check_index,
                "required_keywords",
                true,
                None,
                "required_keywords check passed".to_string(),
            )
        }
        VerificationCheckSpec::NumericRange {
            json_pointer,
            min,
            max,
        } => {
            let Some(val) = output_json.pointer(json_pointer) else {
                return plain_outcome(
                    check_index,
                    "numeric_range",
                    false,
                    None,
                    format!("json_pointer '{json_pointer}' not found"),
                );
            };
            let Some(num) = val.as_f64() else {
                return plain_outcome(
                    check_index,
                    "numeric_range",
                    false,
                    None,
                    format!("value at '{json_pointer}' is not a number"),
                );
            };
            if let Some(lo) = min {
                if num < *lo {
                    return plain_outcome(
                        check_index,
                        "numeric_range",
                        false,
                        None,
                        format!("value {num} at '{json_pointer}' is below min {lo}"),
                    );
                }
            }
            if let Some(hi) = max {
                if num > *hi {
                    return plain_outcome(
                        check_index,
                        "numeric_range",
                        false,
                        None,
                        format!("value {num} at '{json_pointer}' exceeds max {hi}"),
                    );
                }
            }
            plain_outcome(
                check_index,
                "numeric_range",
                true,
                None,
                "numeric_range check passed".to_string(),
            )
        }
        VerificationCheckSpec::LlmJudge { .. } => plain_outcome(
            check_index,
            "llm_judge",
            false,
            None,
            "llm_judge requires gateway evaluation".to_string(),
        ),
        VerificationCheckSpec::InventoryGrounding {
            allowed_identifiers,
            pattern_regex,
            forbid_unlisted,
            max_unlisted,
        } => evaluate_inventory_grounding(
            check_index,
            output_json,
            allowed_identifiers,
            pattern_regex.as_deref(),
            *forbid_unlisted,
            *max_unlisted,
        ),
        VerificationCheckSpec::AtomicClaims { .. } => plain_outcome(
            check_index,
            "atomic_claims",
            false,
            None,
            "atomic_claims requires gateway evaluation".to_string(),
        ),
    }
}

/// Builds a contract-bounded [`SurgicalRepairDirective`] from atomic claim verdicts,
/// explicitly preserving verified claims and targeting only unsupported/contradicted spans.
#[must_use]
pub fn build_surgical_repair_directive(verdicts: &[AtomicClaimVerdict]) -> SurgicalRepairDirective {
    let mut preserve_claims = Vec::new();
    let mut repair_claims = Vec::new();

    for v in verdicts {
        match v.status {
            ClaimEntailmentStatus::Supported | ClaimEntailmentStatus::LabeledEstimate => {
                preserve_claims.push(v.claim_text.clone());
            }
            ClaimEntailmentStatus::Unsupported | ClaimEntailmentStatus::Contradicted => {
                repair_claims.push(v.clone());
            }
        }
    }

    let mut lines = Vec::new();
    if preserve_claims.is_empty() {
        lines.push("PRESERVE (DO NOT DELETE OR BLANK TO NR): (none)".to_string());
    } else {
        lines.push("PRESERVE (DO NOT DELETE OR BLANK TO NR):".to_string());
        for (i, c) in preserve_claims.iter().enumerate() {
            lines.push(format!("  {}. {}", i + 1, c));
        }
    }

    if repair_claims.is_empty() {
        lines.push(
            "SURGICALLY FIX OR REMOVE ONLY THESE UNSUPPORTED/CONTRADICTED SPANS: (none)"
                .to_string(),
        );
    } else {
        lines.push(
            "SURGICALLY FIX OR REMOVE ONLY THESE UNSUPPORTED/CONTRADICTED SPANS:".to_string(),
        );
        for c in &repair_claims {
            let status_str = match c.status {
                ClaimEntailmentStatus::Unsupported => "unsupported",
                ClaimEntailmentStatus::Contradicted => "contradicted",
                ClaimEntailmentStatus::Supported => "supported",
                ClaimEntailmentStatus::LabeledEstimate => "labeled_estimate",
            };
            let span = c
                .span_quote
                .as_deref()
                .map(|q| format!(" | span: \"{q}\""))
                .unwrap_or_default();
            lines.push(format!(
                "  - [{}] ({status_str}) {}{} — {}",
                c.claim_id, c.claim_text, span, c.reason
            ));
        }
    }

    SurgicalRepairDirective {
        preserve_claims,
        repair_claims,
        instructions: lines.join("\n"),
    }
}

/// Evaluates atomic claim verdicts deterministically and returns the check outcome plus
/// an optional [`SurgicalRepairDirective`] when the check fails.
#[must_use]
pub fn evaluate_atomic_claim_verdicts(
    check_index: usize,
    verdicts: &[AtomicClaimVerdict],
    target_has_substantive_text: bool,
    min_supported_ratio: f64,
    fail_on_contradiction: bool,
    allow_labeled_estimates: bool,
) -> (VerificationCheckOutcome, Option<SurgicalRepairDirective>) {
    if verdicts.is_empty() {
        if target_has_substantive_text {
            let directive = SurgicalRepairDirective {
                preserve_claims: Vec::new(),
                repair_claims: Vec::new(),
                instructions: "SURGICALLY FIX OR REMOVE ONLY THESE UNSUPPORTED/CONTRADICTED SPANS:\n  - Output contained substantive factual text but zero verifiable atomic claims could be grounded. Ground every empirical claim in the evidence bundle.".to_string(),
            };
            return (
                VerificationCheckOutcome {
                    check_index,
                    kind: "atomic_claims".to_string(),
                    passed: false,
                    score: Some(0),
                    detail: "no atomic claims extracted from substantive target output".to_string(),
                    claims: Vec::new(),
                    cascade_summary: None,
                },
                Some(directive),
            );
        }
        return (
            VerificationCheckOutcome {
                check_index,
                kind: "atomic_claims".to_string(),
                passed: true,
                score: Some(100),
                detail: "no factual claims to verify".to_string(),
                claims: Vec::new(),
                cascade_summary: None,
            },
            None,
        );
    }

    let mut supported_count = 0usize;
    let mut unsupported_count = 0usize;
    let mut contradicted_count = 0usize;
    let mut labeled_estimate_count = 0usize;

    for v in verdicts {
        match v.status {
            ClaimEntailmentStatus::Supported => supported_count += 1,
            ClaimEntailmentStatus::Unsupported => unsupported_count += 1,
            ClaimEntailmentStatus::Contradicted => contradicted_count += 1,
            ClaimEntailmentStatus::LabeledEstimate => labeled_estimate_count += 1,
        }
    }

    let effective_supported = supported_count
        + if allow_labeled_estimates {
            labeled_estimate_count
        } else {
            0
        };
    let ratio = effective_supported as f64 / verdicts.len() as f64;
    let clamped_min = min_supported_ratio.clamp(0.0, 1.0);
    let contradiction_failed = fail_on_contradiction && contradicted_count > 0;
    let passed = !contradiction_failed && (ratio + f64::EPSILON >= clamped_min);
    let score = (ratio * 100.0).round().clamp(0.0, 100.0) as u8;
    let detail = format!(
        "atomic_claims: {supported_count} supported, {labeled_estimate_count} labeled_estimate, {unsupported_count} unsupported, {contradicted_count} contradicted (ratio={ratio:.2}, min={clamped_min:.2})"
    );
    let directive = if passed {
        None
    } else {
        Some(build_surgical_repair_directive(verdicts))
    };

    (
        VerificationCheckOutcome {
            check_index,
            kind: "atomic_claims".to_string(),
            passed,
            score: Some(score),
            detail,
            claims: verdicts.to_vec(),
            cascade_summary: None,
        },
        directive,
    )
}

fn evaluate_inventory_grounding(
    check_index: usize,
    output_json: &serde_json::Value,
    allowed_identifiers: &[String],
    pattern_regex: Option<&str>,
    forbid_unlisted: bool,
    max_unlisted: usize,
) -> VerificationCheckOutcome {
    let mut texts = Vec::new();
    collect_json_strings(output_json, &mut texts);
    let joined = texts.join("\n");

    let mut inferred_prefixes: Vec<String> = Vec::new();
    let allowed_norm: Vec<String> = allowed_identifiers
        .iter()
        .map(|s| {
            let n = normalize_inventory_token(s);
            if let Some((pfx, _)) = n.split_once(':') {
                let p = pfx.trim().to_ascii_lowercase();
                if p.len() >= 2 && !inferred_prefixes.contains(&p) {
                    inferred_prefixes.push(p);
                }
            }
            n
        })
        .filter(|s| !s.is_empty())
        .collect();
    let extracted = extract_inventory_identifiers(&joined, pattern_regex, &inferred_prefixes);

    let mut unlisted_unique = Vec::new();
    let mut unlisted_total = 0usize;
    for tok in &extracted {
        let norm = normalize_inventory_token(tok);
        let is_allowed = allowed_norm.iter().any(|a| a.eq_ignore_ascii_case(&norm));
        if !is_allowed {
            unlisted_total += 1;
            if !unlisted_unique
                .iter()
                .any(|u: &String| u.eq_ignore_ascii_case(&norm))
            {
                unlisted_unique.push(norm);
            }
        }
    }

    let total_found = extracted.len();
    let passed = !forbid_unlisted || unlisted_unique.len() <= max_unlisted;
    let score = (total_found.saturating_sub(unlisted_total) * 100)
        .checked_div(total_found)
        .map_or(100, |v| v as u8);
    let detail = if passed {
        format!(
            "inventory_grounding check passed ({total_found} identifier(s) checked, {} unlisted)",
            unlisted_unique.len()
        )
    } else {
        format!(
            "inventory_grounding failed: {} unlisted identifier(s) (max {max_unlisted}): {}",
            unlisted_unique.len(),
            unlisted_unique.join(", ")
        )
    };

    VerificationCheckOutcome {
        check_index,
        kind: "inventory_grounding".to_string(),
        passed,
        score: Some(score),
        detail,
        claims: Vec::new(),
        cascade_summary: None,
    }
}

fn collect_json_strings(val: &serde_json::Value, out: &mut Vec<String>) {
    match val {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_json_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values() {
                collect_json_strings(v, out);
            }
        }
        _ => {}
    }
}

fn normalize_inventory_token(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim()
        .to_string()
}

fn extract_inventory_identifiers(
    text: &str,
    pattern_hint: Option<&str>,
    inferred_prefixes: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut masked_spans: Vec<(usize, usize)> = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_end) = text[i + 1..].find(']') {
                let inner = &text[i + 1..i + 1 + rel_end];
                if let Some(canonical) = normalize_bracketed_prefixed_token(inner) {
                    let span_end = i + 1 + rel_end + 1;
                    out.push(canonical);
                    masked_spans.push((i, span_end));
                    i = span_end;
                    continue;
                }
            }
        }
        i += 1;
    }

    let mut prefixes: Vec<String> = inferred_prefixes.to_vec();
    if let Some(hint) = pattern_hint {
        // Pure zero-dep prefix extraction from regex/hint strings (e.g. "arxiv:\\d{4}\\.\\d{5}"
        // or "iso3166:").
        for seg in hint.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-') {
            if seg.len() >= 2
                && seg.as_bytes()[0].is_ascii_alphabetic()
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                let p = seg.to_ascii_lowercase();
                if !prefixes.contains(&p) {
                    prefixes.push(p);
                }
            }
        }
    }

    if !prefixes.is_empty() {
        // Build text with accepted bracketed spans replaced by spaces so adjacent
        // `[arxiv:2401.00001][arxiv:2402.00002]` citations do not merge in the bare scan.
        let bare_text = if masked_spans.is_empty() {
            text.to_string()
        } else {
            let mut buf = String::with_capacity(text.len());
            let mut cur = 0usize;
            for (s, e) in &masked_spans {
                buf.push_str(&text[cur..*s]);
                buf.push(' ');
                cur = *e;
            }
            buf.push_str(&text[cur..]);
            buf
        };
        for word in bare_text.split_whitespace() {
            let clean = word.trim_matches(|c: char| {
                matches!(
                    c,
                    '[' | ']' | '(' | ')' | ',' | '.' | ';' | ':' | '"' | '\''
                )
            });
            if let Some((pfx, rest)) = clean.split_once(':') {
                if !rest.is_empty()
                    && prefixes.iter().any(|p| p == &pfx.to_ascii_lowercase())
                    && !out.iter().any(|e| e.eq_ignore_ascii_case(clean))
                {
                    out.push(clean.to_string());
                }
            }
        }
    }

    out
}

fn normalize_bracketed_prefixed_token(inner: &str) -> Option<String> {
    if inner.is_empty() || inner.contains('[') || inner.contains(']') {
        return None;
    }
    let (prefix, id) = inner.split_once(':')?;
    let p = prefix.trim();
    let rest = id.trim();
    if p.is_empty()
        || rest.is_empty()
        || rest.chars().any(char::is_whitespace)
        || !p
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some(format!("{p}:{rest}"))
}

/// Decides the final [`VerificationVerdict`] from check outcomes, policy, remediation budget,
/// and `INV-05` `OUTCOME_UNKNOWN` guard.
#[must_use]
pub fn decide_verification_verdict(
    outcomes: &[VerificationCheckOutcome],
    policy: &VerificationPolicy,
    remediations_used: u32,
    has_outcome_unknown_effect: bool,
) -> VerificationVerdict {
    if has_outcome_unknown_effect {
        // INV-05: Never mark Passed or auto-remediate while an external side effect is OUTCOME_UNKNOWN.
        return VerificationVerdict::EscalatedForHuman;
    }
    if outcomes.iter().all(|o| o.passed) {
        return VerificationVerdict::Passed;
    }

    match policy.on_failure {
        VerificationFailureAction::Fail => VerificationVerdict::Failed,
        VerificationFailureAction::EscalateHuman => VerificationVerdict::EscalatedForHuman,
        VerificationFailureAction::TriggerReplan => {
            if has_outcome_unknown_effect {
                // INV-05: Never auto-replan around unresolved OUTCOME_UNKNOWN external effects.
                VerificationVerdict::EscalatedForHuman
            } else if remediations_used < policy.max_remediations {
                VerificationVerdict::RemediateReplan
            } else {
                VerificationVerdict::Failed
            }
        }
        VerificationFailureAction::RetryWithFeedback => {
            if has_outcome_unknown_effect {
                // INV-05: Never auto-retry around unresolved OUTCOME_UNKNOWN external effects.
                VerificationVerdict::EscalatedForHuman
            } else if remediations_used < policy.max_remediations {
                VerificationVerdict::RetryTaskWithFeedback
            } else {
                VerificationVerdict::Failed
            }
        }
    }
}

const KNOWN_MODEL_FAMILIES: &[&str] = &[
    "nemotron",
    "gpt",
    "o1",
    "o3",
    "o4",
    "qwen",
    "claude",
    "gemini",
    "gemma",
    "llama",
    "deepseek",
    "kimi",
    "glm",
    "minimax",
    "mistral",
    "mixtral",
    "command",
    "phi",
    "granite",
    "olmo",
    "starcoder",
    "allam",
    "stepfun",
    "step",
    "inkling",
    "laguna",
];

/// Normalizes a model identifier into `(optional_vendor, family_root)` for cross-family
/// judge separation (e.g. `"nvidia/nemotron-3.5-bolt"` -> `(Some("nvidia"), "nemotron")`,
/// `"nvidia:deepseek-ai/deepseek-v4.1-flash"` -> `(Some("deepseek-ai"), "deepseek")`).
#[must_use]
pub fn normalize_model_family(model_id: &str) -> (Option<String>, String) {
    let lower = model_id.trim().to_ascii_lowercase();
    let (vendor, slug) = if let Some((v, s)) = lower.rsplit_once('/') {
        let v_root = v.split(':').next_back().unwrap_or(v).trim();
        (Some(v_root.to_string()), s.trim())
    } else if let Some((v, s)) = lower.split_once(':') {
        (Some(v.trim().to_string()), s.trim())
    } else {
        (None, lower.as_str())
    };
    let slug_clean = slug.split(':').next().unwrap_or(slug);
    for fam in KNOWN_MODEL_FAMILIES {
        if slug_clean.starts_with(fam) || slug_clean.split(['-', '_', '.']).any(|part| part == *fam)
        {
            return (vendor, (*fam).to_string());
        }
    }
    (vendor, slug_clean.to_string())
}

fn normalize_ws_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn canonical_source_key(id: &str) -> String {
    id.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim()
        .to_ascii_lowercase()
}

fn find_matching_source<'a>(
    witness_source_id: &str,
    sources: &'a [EvidenceSourceSlice],
) -> Option<&'a EvidenceSourceSlice> {
    let key = canonical_source_key(witness_source_id);
    if key.is_empty() {
        return None;
    }
    sources
        .iter()
        .find(|s| canonical_source_key(&s.source_id) == key)
}

fn is_explicit_derived_estimate(claim_text: &str) -> bool {
    let lower = claim_text.to_ascii_lowercase();
    lower.contains("derived estimate")
        || lower.contains("estimated")
        || lower.contains("approx.")
        || lower.contains("approximately")
        || lower.split_whitespace().any(|w| w.starts_with('~'))
}

fn strip_numeric_commas(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    for (i, &b) in bytes.iter().enumerate() {
        if b == b','
            && i > 0
            && i + 1 < bytes.len()
            && bytes[i - 1].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
        {
            continue;
        }
        out.push(b as char);
    }
    out
}

fn extract_protected_factual_tokens(claim_text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for raw in claim_text.split_whitespace() {
        let trimmed = raw.trim_matches(|c: char| {
            matches!(
                c,
                ',' | '.' | ';' | ':' | '!' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\''
            )
        });
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
        let is_cve_or_id = lower.starts_with("cve-")
            || lower.starts_with("arxiv:")
            || (trimmed.len() >= 7
                && trimmed.len() <= 40
                && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
                && trimmed.bytes().any(|b| b.is_ascii_digit())
                && trimmed
                    .bytes()
                    .any(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F')));
        let is_currency = trimmed.starts_with('$') && has_digit;
        let is_percent = trimmed.ends_with('%') && has_digit;
        let starts_numeric = trimmed
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_digit() || ((*b == b'-' || *b == b'+') && has_digit));
        let is_version = lower.starts_with('v')
            && trimmed
                .as_bytes()
                .get(1)
                .is_some_and(|b| b.is_ascii_digit())
            && trimmed.contains('.');

        if (is_cve_or_id || is_currency || is_percent || starts_numeric || is_version)
            && !tokens
                .iter()
                .any(|t: &String| t.eq_ignore_ascii_case(trimmed))
        {
            tokens.push(trimmed.to_string());
        }
    }
    tokens
}

fn token_present_in_text(token: &str, haystack_ws_lower: &str) -> bool {
    let needle = token.to_ascii_lowercase();
    if bounded_substring_match(&needle, haystack_ws_lower) {
        return true;
    }
    let needle_nocomma = strip_numeric_commas(&needle);
    let hay_nocomma = strip_numeric_commas(haystack_ws_lower);
    if needle_nocomma != needle && bounded_substring_match(&needle_nocomma, &hay_nocomma) {
        return true;
    }
    if let Some(stripped) = needle_nocomma.strip_prefix('$') {
        if bounded_substring_match(stripped, &hay_nocomma) {
            return true;
        }
    }
    false
}

fn bounded_substring_match(needle: &str, haystack: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hb = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs_start = start + pos;
        let abs_end = abs_start + needle.len();
        let left_ok = abs_start == 0
            || !hb[abs_start - 1].is_ascii_alphanumeric() && hb[abs_start - 1] != b'.';
        let right_ok =
            abs_end == hb.len() || !hb[abs_end].is_ascii_alphanumeric() && hb[abs_end] != b'.';
        if left_ok && right_ok {
            return true;
        }
        start = abs_start + 1;
    }
    false
}

/// Deterministic Tier 1 provenance & protected-value checker (`$0`, zero LLM calls).
///
/// Enforces:
/// 1. Supplied `witness_source_id` must exist in `sources`.
/// 2. Supplied `span_quote` (whitespace/case normalized) must match verbatim in the matched source
///    (or across `sources` if `witness_source_id` is `None`).
/// 3. Protected factual tokens (numbers, percentages, currency, dates, CVE/arXiv/commit IDs)
///    are verified against the matched evidence slice; ungrounded tokens trigger
///    `NeedsModelVerification` (or `ContradictedOrMissing` when `strict_numeric_grounding == true`).
/// 4. Claims with a matched `witness_source_id`, verbatim `span_quote` (or verbatim normalized
///    claim text), and all protected tokens grounded resolve immediately as `VerifiedExact`.
#[must_use]
pub fn verify_claim_deterministically(
    claim_text: &str,
    witness_source_id: Option<&str>,
    span_quote: Option<&str>,
    sources: &[EvidenceSourceSlice],
) -> DeterministicClaimCheck {
    verify_claim_deterministically_with_options(
        "c1",
        claim_text,
        witness_source_id,
        span_quote,
        sources,
        false,
    )
}

/// Parameterized variant of [`verify_claim_deterministically`] supporting explicit `claim_id`
/// and `strict_numeric_grounding`.
#[must_use]
pub fn verify_claim_deterministically_with_options(
    claim_id: &str,
    claim_text: &str,
    witness_source_id: Option<&str>,
    span_quote: Option<&str>,
    sources: &[EvidenceSourceSlice],
    strict_numeric_grounding: bool,
) -> DeterministicClaimCheck {
    let owned_witness = witness_source_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let owned_quote = span_quote
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let matched_source = if let Some(ref wid) = owned_witness {
        match find_matching_source(wid, sources) {
            Some(src) => Some(src),
            None => {
                let reason = format!("unknown witness_source_id '{wid}'");
                return DeterministicClaimCheck {
                    claim_id: claim_id.to_string(),
                    witness_source_id: owned_witness,
                    span_quote: owned_quote,
                    status: DeterministicCheckStatus::ContradictedOrMissing,
                    reason,
                };
            }
        }
    } else {
        None
    };

    let mut span_matched = false;
    if let Some(ref quote) = owned_quote {
        let norm_quote = normalize_ws_lower(quote);
        let found = match matched_source {
            Some(src) => normalize_ws_lower(&src.content).contains(&norm_quote),
            None => sources
                .iter()
                .any(|s| normalize_ws_lower(&s.content).contains(&norm_quote)),
        };
        if !found {
            return DeterministicClaimCheck {
                claim_id: claim_id.to_string(),
                witness_source_id: owned_witness,
                span_quote: owned_quote,
                status: DeterministicCheckStatus::ContradictedOrMissing,
                reason: "span_quote not found in evidence source".to_string(),
            };
        }
        span_matched = true;
    }

    let protected_tokens = extract_protected_factual_tokens(claim_text);
    let derived_estimate = is_explicit_derived_estimate(claim_text);
    let norm_sources: Vec<String> = sources
        .iter()
        .map(|s| normalize_ws_lower(&s.content))
        .collect();
    let matched_norm = matched_source.map(|s| normalize_ws_lower(&s.content));

    let mut missing_all = Vec::new();
    let mut missing_in_pinned = Vec::new();
    for tok in &protected_tokens {
        let in_any = norm_sources
            .iter()
            .any(|hay| token_present_in_text(tok, hay));
        if !in_any {
            missing_all.push(tok.clone());
        } else if let Some(ref pinned_hay) = matched_norm {
            if !token_present_in_text(tok, pinned_hay) {
                missing_in_pinned.push(tok.clone());
            }
        }
    }

    if !missing_all.is_empty() && !derived_estimate {
        let status = if strict_numeric_grounding {
            DeterministicCheckStatus::ContradictedOrMissing
        } else {
            DeterministicCheckStatus::NeedsModelVerification
        };
        return DeterministicClaimCheck {
            claim_id: claim_id.to_string(),
            witness_source_id: owned_witness,
            span_quote: owned_quote,
            status,
            reason: format!("ungrounded protected value(s): {}", missing_all.join(", ")),
        };
    }

    if !missing_in_pinned.is_empty() && !derived_estimate {
        return DeterministicClaimCheck {
            claim_id: claim_id.to_string(),
            witness_source_id: owned_witness,
            span_quote: owned_quote,
            status: DeterministicCheckStatus::NeedsModelVerification,
            reason: format!(
                "protected value(s) absent from cited witness slice: {}",
                missing_in_pinned.join(", ")
            ),
        };
    }

    if matched_source.is_some() && span_matched && !derived_estimate {
        return DeterministicClaimCheck {
            claim_id: claim_id.to_string(),
            witness_source_id: owned_witness,
            span_quote: owned_quote,
            status: DeterministicCheckStatus::VerifiedExact,
            reason:
                "verified deterministically against cited witness_source_id and verbatim span_quote"
                    .to_string(),
        };
    }

    DeterministicClaimCheck {
        claim_id: claim_id.to_string(),
        witness_source_id: owned_witness,
        span_quote: owned_quote,
        status: DeterministicCheckStatus::NeedsModelVerification,
        reason: if derived_estimate {
            "labeled estimate requires model verification".to_string()
        } else {
            "requires semantic model verification".to_string()
        },
    }
}

/// Selects the per-source slice(s) for Tier 2 isolated verification:
/// returns ONLY the matched `witness_source_id` when cited, or up to `limit`
/// highest lexical-overlap slices otherwise (preventing cross-source conflation).
#[must_use]
pub fn select_top_evidence_slices<'a>(
    claim_text: &str,
    witness_source_id: Option<&str>,
    sources: &'a [EvidenceSourceSlice],
    limit: usize,
) -> Vec<&'a EvidenceSourceSlice> {
    if let Some(wid) = witness_source_id {
        if let Some(matched) = find_matching_source(wid, sources) {
            return vec![matched];
        }
    }
    if sources.is_empty() || limit == 0 {
        return Vec::new();
    }

    let claim_terms: HashSet<String> = normalize_ws_lower(claim_text)
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .filter(|w| w.len() >= 3 || w.bytes().any(|b| b.is_ascii_digit()))
        .map(str::to_string)
        .collect();

    let mut scored: Vec<(usize, usize, &'a EvidenceSourceSlice)> = sources
        .iter()
        .enumerate()
        .map(|(idx, src)| {
            let src_norm = normalize_ws_lower(&src.content);
            let overlap = claim_terms
                .iter()
                .filter(|term| src_norm.contains(term.as_str()))
                .count();
            (overlap, idx, src)
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(limit).map(|(_, _, s)| s).collect()
}

/// Ranks ALL eligible cross-family judge [`ModelSpec`] candidates distinct from
/// `producer_model_id`, excluding providers in `excluded_providers` (e.g. circuits
/// currently `Open`), preferring capacity headroom, non-Economy tiers, and provider diversity.
#[must_use]
pub fn rank_cross_family_judge_models<'a>(
    producer_model_id: &str,
    candidates: &'a [ModelSpec],
    excluded_providers: &HashSet<String>,
) -> Vec<&'a ModelSpec> {
    rank_cross_family_judge_models_with_tpm(
        producer_model_id,
        candidates,
        excluded_providers,
        &BTreeMap::new(),
    )
}

/// Capacity-aware variant of [`rank_cross_family_judge_models`] accepting optional
/// per-provider TPM ceilings (`default_tpm`) to prefer higher-headroom providers over
/// tiny free-tier caps when metadata is available.
#[must_use]
pub fn rank_cross_family_judge_models_with_tpm<'a>(
    producer_model_id: &str,
    candidates: &'a [ModelSpec],
    excluded_providers: &HashSet<String>,
    provider_tpm: &BTreeMap<String, u32>,
) -> Vec<&'a ModelSpec> {
    let (prod_vendor, prod_family) = normalize_model_family(producer_model_id);
    let excluded_lower: HashSet<String> = excluded_providers
        .iter()
        .map(|p| p.trim().to_ascii_lowercase())
        .collect();

    let mut eligible: Vec<(&'a ModelSpec, bool, u32, bool)> = candidates
        .iter()
        .filter(|m| {
            if !m.enabled || m.health == ModelHealthStatus::Unavailable {
                return false;
            }
            if m.model_id.eq_ignore_ascii_case(producer_model_id) {
                return false;
            }
            if excluded_lower.contains(&m.provider.trim().to_ascii_lowercase()) {
                return false;
            }
            let (_, cand_family) = normalize_model_family(&m.model_id);
            cand_family != prod_family
        })
        .map(|m| {
            let (cand_vendor, _) = normalize_model_family(&m.model_id);
            let diff_provider = prod_vendor
                .as_deref()
                .map(|pv| !pv.eq_ignore_ascii_case(&m.provider))
                .unwrap_or(true)
                && cand_vendor
                    .as_deref()
                    .zip(prod_vendor.as_deref())
                    .map(|(cv, pv)| !cv.eq_ignore_ascii_case(pv))
                    .unwrap_or(true);
            let tpm = provider_tpm
                .get(&m.provider.trim().to_ascii_lowercase())
                .copied()
                .unwrap_or(u32::MAX);
            let healthy_headroom = tpm >= 20_000 && m.context_window_tokens >= 32_000;
            (m, diff_provider, tpm, healthy_headroom)
        })
        .collect();

    eligible.sort_by(
        |(a, a_diff_prov, a_tpm, a_headroom), (b, b_diff_prov, b_tpm, b_headroom)| {
            b_diff_prov
                .cmp(a_diff_prov)
                .then_with(|| {
                    (a.health != ModelHealthStatus::Healthy)
                        .cmp(&(b.health != ModelHealthStatus::Healthy))
                })
                .then_with(|| b_headroom.cmp(a_headroom))
                .then_with(|| b_tpm.cmp(a_tpm))
                .then_with(|| {
                    (b.cost_tier != crate::routing::ModelCostTier::Economy)
                        .cmp(&(a.cost_tier != crate::routing::ModelCostTier::Economy))
                })
                .then_with(|| b.cost_tier.cmp(&a.cost_tier))
                .then_with(|| {
                    let a_caps = u8::from(a.capabilities.contains(&ModelCapability::Reasoning))
                        + u8::from(a.capabilities.contains(&ModelCapability::StructuredOutput));
                    let b_caps = u8::from(b.capabilities.contains(&ModelCapability::Reasoning))
                        + u8::from(b.capabilities.contains(&ModelCapability::StructuredOutput));
                    b_caps.cmp(&a_caps)
                })
                .then_with(|| b.context_window_tokens.cmp(&a.context_window_tokens))
                .then_with(|| a.expected_latency_ms.cmp(&b.expected_latency_ms))
                .then_with(|| a.model_id.cmp(&b.model_id))
        },
    );

    // Diversity interleave: spread top fallback slots across distinct providers/vendors so
    // transient provider outages (429/503) do not retry the exact same provider twice first.
    let mut primary_per_provider: Vec<&'a ModelSpec> = Vec::with_capacity(eligible.len());
    let mut remainder: Vec<&'a ModelSpec> = Vec::new();
    let mut seen_provider_keys: HashSet<String> = HashSet::new();
    for (m, _, _, _) in eligible {
        let (vendor, _) = normalize_model_family(&m.model_id);
        let diversity_key = format!(
            "{}:{}",
            m.provider.trim().to_ascii_lowercase(),
            vendor.unwrap_or_default()
        );
        if seen_provider_keys.insert(diversity_key) {
            primary_per_provider.push(m);
        } else {
            remainder.push(m);
        }
    }
    primary_per_provider.extend(remainder);
    primary_per_provider
}

/// Returns an ordered list of ALL eligible cross-family judge [`ModelSpec`] candidates
/// distinct from `producer_model_id`.
#[must_use]
pub fn select_cross_family_judge_candidates<'a>(
    producer_model_id: &str,
    candidates: &'a [ModelSpec],
) -> Vec<&'a ModelSpec> {
    rank_cross_family_judge_models(producer_model_id, candidates, &HashSet::new())
}

/// Selects the top cross-family judge [`ModelSpec`] distinct from `producer_model_id`.
#[must_use]
pub fn select_cross_family_judge_model<'a>(
    producer_model_id: &str,
    candidates: &'a [ModelSpec],
) -> Option<&'a ModelSpec> {
    rank_cross_family_judge_models(producer_model_id, candidates, &HashSet::new())
        .into_iter()
        .next()
}

fn validate_json_against_schema(
    value: &serde_json::Value,
    schema: &serde_json::Value,
) -> Result<(), String> {
    if let Some(expected_type) = schema.get("type").and_then(|v| v.as_str()) {
        let actual_ok = match expected_type {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.is_i64() || value.is_u64(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => true,
        };
        if !actual_ok {
            return Err(format!("expected JSON type '{expected_type}'"));
        }
    }

    if let Some(req) = schema.get("required").and_then(|v| v.as_array()) {
        let obj = value
            .as_object()
            .ok_or_else(|| "expected JSON object for 'required' fields".to_string())?;
        for field in req {
            if let Some(name) = field.as_str() {
                if !obj.contains_key(name) {
                    return Err(format!("missing required field '{name}'"));
                }
            }
        }
    }

    if let Some(props) = schema.get("properties").and_then(|v| v.as_object()) {
        if let Some(obj) = value.as_object() {
            for (k, sub_schema) in props {
                if let Some(sub_val) = obj.get(k) {
                    validate_json_against_schema(sub_val, sub_schema)
                        .map_err(|e| format!("field '{k}': {e}"))?;
                }
            }
        }
    }

    Ok(())
}
