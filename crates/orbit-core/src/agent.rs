//! Immutable Agent Registry models and admission checks (`REQ-LFC-001`, `REQ-LFC-002`, `REQ-LFC-005`).

use core::fmt;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::budget::BudgetLimits;
use crate::capability::CapabilitySet;
use crate::error::CoreError;
use crate::ids::AgentId;

/// Operational lifecycle status of a registered agent blueprint (`REQ-LFC-002`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Active,
    Paused,
    Deprecated,
    Deregistered,
}

impl fmt::Display for AgentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
            Self::Deprecated => "DEPRECATED",
            Self::Deregistered => "DEREGISTERED",
        };
        f.write_str(label)
    }
}

/// Immutable, versioned agent blueprint (`REQ-LFC-001`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSpec {
    pub agent_id: AgentId,
    pub version: String,
    pub name: String,
    pub runtime: String,
    pub entrypoint: String,
    pub capability_ceiling: CapabilitySet,
    pub default_budget: BudgetLimits,
    pub checkpoint_schema_version: u32,
    pub status: AgentStatus,
    pub created_at: OffsetDateTime,
}

impl AgentSpec {
    /// Returns `true` if the immutable specification fields (excluding `status` and `created_at`)
    /// match `other` identically.
    #[must_use]
    pub fn has_identical_immutable_spec(&self, other: &Self) -> bool {
        self.agent_id == other.agent_id
            && self.version == other.version
            && self.name == other.name
            && self.runtime == other.runtime
            && self.entrypoint == other.entrypoint
            && self.capability_ceiling == other.capability_ceiling
            && self.default_budget == other.default_budget
            && self.checkpoint_schema_version == other.checkpoint_schema_version
    }
}

/// Validates agent registration against an optional existing `(agent_id, version)` record (`REQ-LFC-001`).
///
/// - Validates `incoming.default_budget` and non-empty metadata fields.
/// - Re-registering an existing `(agent_id, version)` with differing immutable config returns
///   [`CoreError::AgentVersionConflict`].
/// - Re-registering an identical spec is idempotent (`Ok(())`).
pub fn validate_registration(
    existing: Option<&AgentSpec>,
    incoming: &AgentSpec,
) -> Result<(), CoreError> {
    if incoming.version.trim().is_empty()
        || incoming.name.trim().is_empty()
        || incoming.runtime.trim().is_empty()
        || incoming.entrypoint.trim().is_empty()
    {
        return Err(CoreError::InvalidIdentifier {
            reason: "agent version, name, runtime, and entrypoint must be non-empty".to_string(),
        });
    }
    incoming.default_budget.validate()?;

    if let Some(prev) = existing {
        if prev.agent_id == incoming.agent_id
            && prev.version == incoming.version
            && !prev.has_identical_immutable_spec(incoming)
        {
            return Err(CoreError::AgentVersionConflict {
                agent_id: incoming.agent_id,
                version: incoming.version.clone(),
            });
        }
    }
    Ok(())
}

/// Validates task admission against an agent's operational status and declared capability ceiling (`REQ-LFC-002`, `REQ-LFC-005`).
pub fn validate_task_admission(
    spec: &AgentSpec,
    requested_caps: &CapabilitySet,
    now: OffsetDateTime,
) -> Result<(), CoreError> {
    if spec.status != AgentStatus::Active {
        return Err(CoreError::AgentNotActive {
            agent_id: spec.agent_id,
            status: spec.status.to_string(),
        });
    }

    for req_grant in requested_caps.grants() {
        let covered = spec.capability_ceiling.grants().any(|ceil| {
            !ceil.revoked
                && now < ceil.expires_at
                && ceil.capability.subsumes(&req_grant.capability)
                && req_grant.expires_at <= ceil.expires_at
        });

        if !covered {
            return Err(CoreError::CapabilityCeilingExceeded {
                reason: format!(
                    "requested capability {} (expires {}) exceeds ceiling of {}@{}",
                    req_grant.capability.canonical(),
                    req_grant.expires_at,
                    spec.agent_id,
                    spec.version
                ),
            });
        }
    }

    Ok(())
}
