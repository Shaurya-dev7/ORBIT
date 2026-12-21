//! Pure tool registry, cryptographic pinning, and dynamic taint lattice (`orbit-core`, zero I/O).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::capability::{verify_bound_params, CapabilityGrant};
use crate::checkpoint::PayloadRef;
use crate::context_builder::sha256_hex;
use crate::error::CoreError;
use crate::ids::{ContentDigest, ToolId};
use crate::sandbox::SandboxPolicy;

/// Transport / execution kind of a registered external tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Mcp,
    Http,
    Filesystem,
    Wasm,
}

/// Trust classification of data returned by a tool (for dynamic taint tracking).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolTrustLevel {
    Trusted,
    ConfidentialInternal,
    UntrustedExternal,
}

/// Whether a tool performs external mutations (requiring Side-Effect Ledger tracking).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSideEffectClass {
    ReadOnly,
    Mutating,
}

/// Governs how a tool behaves during `RecordedReplay` / `HybridFork` past the fork point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolReplayPolicy {
    Replay,
    Block,
    Live,
}

/// Immutable tool specification registered in the ORBIT kernel ("Rug-Pull Shield").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub tool_id: ToolId,
    pub name: String,
    pub kind: ToolKind,
    pub description: String,
    pub input_schema_json: String,
    pub pinned_definition_digest: ContentDigest,
    pub trust_level: ToolTrustLevel,
    pub side_effect_class: ToolSideEffectClass,
    pub default_replay_policy: ToolReplayPolicy,
    pub endpoint_url: Option<String>,
    pub root_dir: Option<String>,
    pub quarantined: bool,
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policy: Option<SandboxPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_artifact_ref: Option<PayloadRef>,
    pub created_at: OffsetDateTime,
}

/// Verifies that an observed tool definition/schema digest matches the pinned registration digest.
pub fn verify_definition_pin(
    tool_name: &str,
    expected: &ContentDigest,
    observed: &ContentDigest,
) -> Result<(), CoreError> {
    if expected != observed {
        return Err(CoreError::ToolDefinitionDrift {
            tool_name: tool_name.to_string(),
            expected: expected.to_string(),
            observed: observed.to_string(),
        });
    }
    Ok(())
}

/// Dynamic Information Flow Control (IFC) taint lattice persisted per task.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "level", rename_all = "snake_case")]
pub enum TaintState {
    #[default]
    Clean,
    Tainted {
        sources: Vec<String>,
    },
    Confidential,
    TaintedConfidential {
        sources: Vec<String>,
    },
}

impl TaintState {
    /// Returns `true` if the task has ingested untrusted external data.
    #[must_use]
    pub const fn is_tainted(&self) -> bool {
        matches!(
            self,
            Self::Tainted { .. } | Self::TaintedConfidential { .. }
        )
    }

    /// Monotonically joins a tool's [`ToolTrustLevel`] into the current [`TaintState`].
    #[must_use]
    pub fn join(&self, label: ToolTrustLevel, source: &str) -> Self {
        match (self, label) {
            (state, ToolTrustLevel::Trusted) => state.clone(),
            (Self::Clean, ToolTrustLevel::ConfidentialInternal) => Self::Confidential,
            (Self::Confidential, ToolTrustLevel::ConfidentialInternal) => Self::Confidential,
            (Self::Tainted { sources }, ToolTrustLevel::ConfidentialInternal)
            | (Self::TaintedConfidential { sources }, ToolTrustLevel::ConfidentialInternal) => {
                Self::TaintedConfidential {
                    sources: sources.clone(),
                }
            }
            (Self::Clean, ToolTrustLevel::UntrustedExternal) => Self::Tainted {
                sources: vec![source.to_string()],
            },
            (Self::Confidential, ToolTrustLevel::UntrustedExternal) => Self::TaintedConfidential {
                sources: vec![source.to_string()],
            },
            (Self::Tainted { sources }, ToolTrustLevel::UntrustedExternal) => {
                let mut next = sources.clone();
                if !next.iter().any(|s| s == source) {
                    next.push(source.to_string());
                }
                Self::Tainted { sources: next }
            }
            (Self::TaintedConfidential { sources }, ToolTrustLevel::UntrustedExternal) => {
                let mut next = sources.clone();
                if !next.iter().any(|s| s == source) {
                    next.push(source.to_string());
                }
                Self::TaintedConfidential { sources: next }
            }
        }
    }

    /// Monotonically joins another task/blackboard [`TaintState`] into `self`
    /// (anti-laundering join across shared memory / child propagation).
    #[must_use]
    pub fn merge_from(&self, other: &Self) -> Self {
        let mut out = self.clone();
        match other {
            Self::Clean => {}
            Self::Confidential => {
                out = out.join(ToolTrustLevel::ConfidentialInternal, "");
            }
            Self::Tainted { sources } => {
                for src in sources {
                    out = out.join(ToolTrustLevel::UntrustedExternal, src);
                }
            }
            Self::TaintedConfidential { sources } => {
                out = out.join(ToolTrustLevel::ConfidentialInternal, "");
                for src in sources {
                    out = out.join(ToolTrustLevel::UntrustedExternal, src);
                }
            }
        }
        out
    }
}

/// Evaluates whether a task with `task_taint` may invoke `target_tool`.
///
/// Fails closed if the task is `Tainted` and attempts a `Mutating` or external egress
/// (`Http` / `Mcp`) call without an explicit `approved_override`.
pub fn evaluate_taint_policy(
    task_taint: &TaintState,
    target_tool: &ToolSpec,
    approved_override: bool,
) -> Result<(), CoreError> {
    if !task_taint.is_tainted() || approved_override {
        return Ok(());
    }
    let is_egress_or_mutating = target_tool.side_effect_class == ToolSideEffectClass::Mutating
        || matches!(target_tool.kind, ToolKind::Http | ToolKind::Mcp);

    if is_egress_or_mutating {
        let sources = match task_taint {
            TaintState::Tainted { sources } | TaintState::TaintedConfidential { sources } => {
                sources.join(", ")
            }
            _ => String::new(),
        };
        return Err(CoreError::TaintPolicyBlocked {
            tool_name: target_tool.name.clone(),
            taint_reason: format!(
                "task tainted by untrusted source(s) [{sources}] cannot invoke {} ({:?}/{:?}) without approval",
                target_tool.name, target_tool.kind, target_tool.side_effect_class
            ),
        });
    }
    Ok(())
}

/// Evaluates taint policy while honoring parameter-bound capability grants:
/// when a tainted task invokes a `Mutating` tool whose matching grant explicitly freezes
/// sensitive parameters (`!grant.bound_params.is_empty()`), verifies `actual_args` against
/// `grant.bound_params` and allows the pre-authorized safe call if all bindings match.
pub fn evaluate_taint_policy_with_grant(
    task_taint: &TaintState,
    target_tool: &ToolSpec,
    matching_grant: Option<&CapabilityGrant>,
    actual_args: Option<&serde_json::Value>,
    approved_override: bool,
) -> Result<(), CoreError> {
    if !task_taint.is_tainted() || approved_override {
        return Ok(());
    }
    if target_tool.side_effect_class == ToolSideEffectClass::Mutating {
        if let (Some(grant), Some(args)) = (matching_grant, actual_args) {
            if !grant.bound_params.is_empty() {
                verify_bound_params(grant, args)?;
                return Ok(());
            }
        }
    }
    evaluate_taint_policy(task_taint, target_tool, approved_override)
}

/// Recursively canonicalizes a JSON value with lexicographically sorted object keys.
#[must_use]
pub fn canonicalize_json_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (idx, k) in keys.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                out.push_str(&canonicalize_json_value(&map[*k]));
            }
            out.push('}');
            out
        }
        serde_json::Value::Array(arr) => {
            let mut out = String::from("[");
            for (idx, item) in arr.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&canonicalize_json_value(item));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
    }
}

/// Computes the canonical SHA-256 digest of an MCP tool definition across
/// `(name, title, description, inputSchema, outputSchema, annotations)`.
#[must_use]
pub fn compute_canonical_mcp_tool_digest(def: &serde_json::Value) -> ContentDigest {
    let canonical_tuple = serde_json::json!({
        "name": def.get("name").cloned().unwrap_or(serde_json::Value::Null),
        "title": def.get("title").cloned().unwrap_or(serde_json::Value::Null),
        "description": def.get("description").cloned().unwrap_or(serde_json::Value::Null),
        "inputSchema": def.get("inputSchema").or_else(|| def.get("input_schema")).cloned().unwrap_or(serde_json::Value::Null),
        "outputSchema": def.get("outputSchema").or_else(|| def.get("output_schema")).cloned().unwrap_or(serde_json::Value::Null),
        "annotations": def.get("annotations").cloned().unwrap_or(serde_json::Value::Null),
    });
    let canon = canonicalize_json_value(&canonical_tuple);
    ContentDigest::new(sha256_hex(canon.as_bytes()))
        .expect("sha256_hex always produces 64-char hex")
}
