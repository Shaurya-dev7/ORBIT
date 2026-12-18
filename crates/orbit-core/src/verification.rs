//! Verification engine domain rules (`CAP-012` Step 4.3).
//!
//! Pure, deterministic evaluation of structured verification checks (`JsonSchema`,
//! `RequiredKeywords`, `NumericRange`) and verdict resolution honoring `INV-05`
//! (`OUTCOME_UNKNOWN` blocks automatic replanning and escalates to human review).

use serde::{Deserialize, Serialize};

use crate::routing::RoutingMode;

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
    },
}

const fn default_min_score() -> u8 {
    70
}

/// Policy action taken when one or more verification checks fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationFailureAction {
    #[default]
    Fail,
    TriggerReplan,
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

/// Result of evaluating a single verification check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCheckOutcome {
    pub check_index: usize,
    pub kind: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<u8>,
    pub detail: String,
}

/// Final verdict produced by the Verification Engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationVerdict {
    Passed,
    Failed,
    RemediateReplan,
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
                Ok(()) => VerificationCheckOutcome {
                    check_index,
                    kind: "json_schema".to_string(),
                    passed: true,
                    score: None,
                    detail: "json_schema check passed".to_string(),
                },
                Err(reason) => VerificationCheckOutcome {
                    check_index,
                    kind: "json_schema".to_string(),
                    passed: false,
                    score: None,
                    detail: reason,
                },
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
                    return VerificationCheckOutcome {
                        check_index,
                        kind: "required_keywords".to_string(),
                        passed: false,
                        score: None,
                        detail: format!("missing required keyword '{kw}'"),
                    };
                }
            }
            for kw in must_not_contain {
                let needle = if *case_sensitive {
                    kw.clone()
                } else {
                    kw.to_lowercase()
                };
                if hay.contains(&needle) {
                    return VerificationCheckOutcome {
                        check_index,
                        kind: "required_keywords".to_string(),
                        passed: false,
                        score: None,
                        detail: format!("forbidden keyword '{kw}' present"),
                    };
                }
            }
            VerificationCheckOutcome {
                check_index,
                kind: "required_keywords".to_string(),
                passed: true,
                score: None,
                detail: "required_keywords check passed".to_string(),
            }
        }
        VerificationCheckSpec::NumericRange {
            json_pointer,
            min,
            max,
        } => {
            let Some(val) = output_json.pointer(json_pointer) else {
                return VerificationCheckOutcome {
                    check_index,
                    kind: "numeric_range".to_string(),
                    passed: false,
                    score: None,
                    detail: format!("json_pointer '{json_pointer}' not found"),
                };
            };
            let Some(num) = val.as_f64() else {
                return VerificationCheckOutcome {
                    check_index,
                    kind: "numeric_range".to_string(),
                    passed: false,
                    score: None,
                    detail: format!("value at '{json_pointer}' is not a number"),
                };
            };
            if let Some(lo) = min {
                if num < *lo {
                    return VerificationCheckOutcome {
                        check_index,
                        kind: "numeric_range".to_string(),
                        passed: false,
                        score: None,
                        detail: format!("value {num} at '{json_pointer}' is below min {lo}"),
                    };
                }
            }
            if let Some(hi) = max {
                if num > *hi {
                    return VerificationCheckOutcome {
                        check_index,
                        kind: "numeric_range".to_string(),
                        passed: false,
                        score: None,
                        detail: format!("value {num} at '{json_pointer}' exceeds max {hi}"),
                    };
                }
            }
            VerificationCheckOutcome {
                check_index,
                kind: "numeric_range".to_string(),
                passed: true,
                score: None,
                detail: "numeric_range check passed".to_string(),
            }
        }
        VerificationCheckSpec::LlmJudge { .. } => VerificationCheckOutcome {
            check_index,
            kind: "llm_judge".to_string(),
            passed: false,
            score: None,
            detail: "llm_judge requires gateway evaluation".to_string(),
        },
    }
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
    }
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
