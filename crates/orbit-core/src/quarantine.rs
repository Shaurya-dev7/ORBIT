//! Pure CaMeL-style `QuarantinedReader` (`Q-LLM`) schema & output validation (`orbit-core`, zero I/O).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::CoreError;

/// Policy bounds for [`validate_quarantined_schema`] and [`validate_quarantined_output`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantinedExtractPolicy {
    #[serde(default = "default_max_input_bytes")]
    pub max_input_bytes: usize,
    #[serde(default = "default_max_string_field_chars")]
    pub max_string_field_chars: usize,
    #[serde(default = "default_max_fields")]
    pub max_fields: usize,
    #[serde(default = "default_true")]
    pub require_enum_or_primitive: bool,
}

const fn default_max_input_bytes() -> usize {
    32_768
}
const fn default_max_string_field_chars() -> usize {
    256
}
const fn default_max_fields() -> usize {
    16
}
const fn default_true() -> bool {
    true
}

impl Default for QuarantinedExtractPolicy {
    fn default() -> Self {
        Self {
            max_input_bytes: default_max_input_bytes(),
            max_string_field_chars: default_max_string_field_chars(),
            max_fields: default_max_fields(),
            require_enum_or_primitive: default_true(),
        }
    }
}

/// Validates that an extraction `output_schema` is a flat, bounded JSON object schema
/// containing only safe primitive/enum fields (blocking free-form prompt-injection channels).
pub fn validate_quarantined_schema(
    schema: &Value,
    policy: &QuarantinedExtractPolicy,
) -> Result<(), CoreError> {
    let obj = schema
        .as_object()
        .ok_or_else(|| CoreError::QuarantineSchemaViolation {
            reason: "output_schema must be a JSON object".to_string(),
        })?;
    if obj.get("type").and_then(Value::as_str) != Some("object") {
        return Err(CoreError::QuarantineSchemaViolation {
            reason: "output_schema.type must be 'object'".to_string(),
        });
    }
    let props = obj
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| CoreError::QuarantineSchemaViolation {
            reason: "output_schema.properties must be an object".to_string(),
        })?;
    if props.is_empty() || props.len() > policy.max_fields {
        return Err(CoreError::QuarantineSchemaViolation {
            reason: format!(
                "output_schema.properties count {} must be in 1..={}",
                props.len(),
                policy.max_fields
            ),
        });
    }

    for (field, prop_schema) in props {
        let p_obj =
            prop_schema
                .as_object()
                .ok_or_else(|| CoreError::QuarantineSchemaViolation {
                    reason: format!("field '{field}' schema must be an object"),
                })?;
        let has_enum = p_obj
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let ty = p_obj.get("type").and_then(Value::as_str);
        if let Some(t) = ty {
            match t {
                "boolean" | "integer" | "number" | "string" => {}
                other => {
                    if policy.require_enum_or_primitive || !has_enum {
                        return Err(CoreError::QuarantineSchemaViolation {
                            reason: format!(
                                "field '{field}' has disallowed type '{other}'; only boolean, integer, number, string, or enum are permitted"
                            ),
                        });
                    }
                }
            }
        } else if !has_enum {
            return Err(CoreError::QuarantineSchemaViolation {
                reason: format!("field '{field}' must specify a primitive 'type' or 'enum'"),
            });
        }
    }

    Ok(())
}

/// Strictly validates `output` against `schema` and `policy`, rejecting unexpected keys,
/// missing required fields, type mismatches, and over-length strings.
pub fn validate_quarantined_output(
    output: &Value,
    schema: &Value,
    policy: &QuarantinedExtractPolicy,
) -> Result<Value, CoreError> {
    validate_quarantined_schema(schema, policy)?;
    let out_obj = output
        .as_object()
        .ok_or_else(|| CoreError::QuarantineSchemaViolation {
            reason: "extracted output must be a JSON object".to_string(),
        })?;
    let schema_obj = schema
        .as_object()
        .expect("validate_quarantined_schema verified object");
    let props = schema_obj
        .get("properties")
        .and_then(Value::as_object)
        .expect("validate_quarantined_schema verified properties");

    // Reject any unexpected keys so no unvalidated text can escape Q-LLM.
    for key in out_obj.keys() {
        if !props.contains_key(key) {
            return Err(CoreError::QuarantineSchemaViolation {
                reason: format!("unexpected field '{key}' not declared in output_schema"),
            });
        }
    }

    if let Some(req) = schema_obj.get("required").and_then(Value::as_array) {
        for r in req {
            if let Some(req_key) = r.as_str() {
                if !out_obj.contains_key(req_key) {
                    return Err(CoreError::QuarantineSchemaViolation {
                        reason: format!("missing required field '{req_key}'"),
                    });
                }
            }
        }
    }

    for (key, val) in out_obj {
        let prop_schema = &props[key];
        if let Some(enum_vals) = prop_schema.get("enum").and_then(Value::as_array) {
            if !enum_vals.contains(val) {
                return Err(CoreError::QuarantineSchemaViolation {
                    reason: format!("field '{key}' value {val} is not in allowed enum"),
                });
            }
        }
        if let Some(ty) = prop_schema.get("type").and_then(Value::as_str) {
            match ty {
                "boolean" if !val.is_boolean() => {
                    return Err(CoreError::QuarantineSchemaViolation {
                        reason: format!("field '{key}' must be boolean"),
                    });
                }
                "integer" if !(val.is_i64() || val.is_u64()) => {
                    return Err(CoreError::QuarantineSchemaViolation {
                        reason: format!("field '{key}' must be integer"),
                    });
                }
                "number" if !val.is_number() => {
                    return Err(CoreError::QuarantineSchemaViolation {
                        reason: format!("field '{key}' must be number"),
                    });
                }
                "string" => {
                    let s = val
                        .as_str()
                        .ok_or_else(|| CoreError::QuarantineSchemaViolation {
                            reason: format!("field '{key}' must be string"),
                        })?;
                    let schema_max = prop_schema
                        .get("maxLength")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize)
                        .unwrap_or(policy.max_string_field_chars)
                        .min(policy.max_string_field_chars);
                    if s.chars().count() > schema_max {
                        return Err(CoreError::QuarantineSchemaViolation {
                            reason: format!("field '{key}' exceeds max string length {schema_max}"),
                        });
                    }
                }
                _ => {}
            }
        }
    }

    Ok(output.clone())
}
