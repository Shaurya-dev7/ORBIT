//! Pure versioned shared blackboard, ACLs, conflict resolution policies,
//! 3-way structured JSON merge, and TTL resource leases (`orbit-core`, zero I/O).
//!
//! Covers `REQ-STA-001`..`REQ-STA-004`, `REQ-TXN-001`..`REQ-TXN-003`, `REQ-TSK-007`.

use core::fmt;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::capability::{Capability, WildcardPolicy};
use crate::error::CoreError;
use crate::ids::{AttemptEpoch, TaskId, WorkflowId};

/// Strict blackboard isolation scope (`REQ-STA-001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateScope {
    PrivateAgent,
    Task,
    Workflow,
    SharedProject,
}

impl StateScope {
    /// Canonical lowercase wire string for storage & capability namespace prefixes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrivateAgent => "private_agent",
            Self::Task => "task",
            Self::Workflow => "workflow",
            Self::SharedProject => "shared_project",
        }
    }

    /// Parses canonical wire strings strictly.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "private_agent" => Ok(Self::PrivateAgent),
            "task" => Ok(Self::Task),
            "workflow" => Ok(Self::Workflow),
            "shared_project" => Ok(Self::SharedProject),
            _ => Err(CoreError::InvalidIdentifier {
                reason: format!("unknown state scope '{raw}'"),
            }),
        }
    }
}

impl fmt::Display for StateScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Principal-level read/write access control list enforced within a state scope (`REQ-STA-002`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateAcl {
    pub owner: String,
    #[serde(default)]
    pub readers: Vec<String>,
    #[serde(default)]
    pub writers: Vec<String>,
}

impl StateAcl {
    /// Constructs default ACL semantics appropriate for the scope:
    /// - `PrivateAgent` / `Task`: owner-only unless explicitly shared.
    /// - `Workflow` / `SharedProject`: readable & writable by `"*"` within the scope boundary.
    #[must_use]
    pub fn default_for_scope(scope: StateScope, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        match scope {
            StateScope::PrivateAgent | StateScope::Task => Self {
                owner,
                readers: Vec::new(),
                writers: Vec::new(),
            },
            StateScope::Workflow | StateScope::SharedProject => Self {
                owner,
                readers: vec!["*".to_string()],
                writers: vec!["*".to_string()],
            },
        }
    }
}

/// Authorizes a read by exact `principal` (or `"*"` within scope; `owner` always permitted).
pub fn authorize_state_read(acl: &StateAcl, principal: &str) -> Result<(), CoreError> {
    authorize_state_read_any(acl, &[principal])
}

/// Authorizes a write by exact `principal` (or `"*"` within scope; `owner` always permitted).
pub fn authorize_state_write(acl: &StateAcl, principal: &str) -> Result<(), CoreError> {
    authorize_state_write_any(acl, &[principal])
}

/// Authorizes a read when caller carries multiple valid principal identities (e.g., `task_id` & `agent_id`).
pub fn authorize_state_read_any(acl: &StateAcl, principals: &[&str]) -> Result<(), CoreError> {
    if principals.iter().any(|p| {
        !p.is_empty() && (acl.owner == *p || acl.readers.iter().any(|r| r == "*" || r == *p))
    }) {
        Ok(())
    } else {
        Err(CoreError::StateAccessDenied {
            reason: format!(
                "principal {:?} lacks read ACL on owner '{}'",
                principals, acl.owner
            ),
        })
    }
}

/// Authorizes a write when caller carries multiple valid principal identities (e.g., `task_id` & `agent_id`).
pub fn authorize_state_write_any(acl: &StateAcl, principals: &[&str]) -> Result<(), CoreError> {
    if principals.iter().any(|p| {
        !p.is_empty() && (acl.owner == *p || acl.writers.iter().any(|w| w == "*" || w == *p))
    }) {
        Ok(())
    } else {
        Err(CoreError::StateAccessDenied {
            reason: format!(
                "principal {:?} lacks write ACL on owner '{}'",
                principals, acl.owner
            ),
        })
    }
}

/// Validates concrete `(scope, scope_id, key)` and derives canonical `StateRead` / `StateWrite` capabilities (`INV-03`).
///
/// Canonical capability namespace format is `<scope>.<scope_id>.<key>`, e.g., `workflow.<wf_uuid>.notes.summary`.
pub fn validate_state_key_and_namespace(
    scope: StateScope,
    scope_id: &str,
    key: &str,
) -> Result<(String, Capability, Capability), CoreError> {
    if scope_id.is_empty()
        || scope_id.len() > 128
        || scope_id.contains('.')
        || scope_id.contains('*')
        || scope_id.contains('/')
        || scope_id.contains('\\')
        || scope_id.chars().any(char::is_whitespace)
    {
        return Err(CoreError::InvalidCapability {
            reason: format!("invalid state scope_id '{scope_id}'"),
        });
    }
    if key.is_empty() || key.contains('*') {
        return Err(CoreError::InvalidCapability {
            reason: format!("concrete state key '{key}' must be non-empty and contain no '*'"),
        });
    }

    // Validate `scope_id` and `key` independently through capability namespace rules first.
    let _ = Capability::state_read(scope_id, WildcardPolicy::Deny)?;
    let _ = Capability::state_read(key, WildcardPolicy::Deny)?;

    let ns = format!("{}.{}.{}", scope.as_str(), scope_id, key);
    let read_cap = Capability::state_read(ns.clone(), WildcardPolicy::Deny)?;
    let write_cap = Capability::state_write(ns.clone(), WildcardPolicy::Deny)?;
    Ok((ns, read_cap, write_cap))
}

/// Returns the canonical lease resource key guarding an `ExclusiveLock` state key.
#[must_use]
pub fn exclusive_state_lease_key(scope: StateScope, scope_id: &str, key: &str) -> String {
    format!("state:{}:{scope_id}:{key}", scope.as_str())
}

/// Explicit concurrency conflict policy configured per key/write (`REQ-TXN-002`, `REQ-TXN-003`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    #[default]
    RejectStale,
    SerializeQueue,
    ExclusiveLock,
    StructuredMerge,
    Escalate,
}

/// Deterministic decision returned by [`evaluate_state_write`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum StateConflictDecision {
    Apply {
        new_version: u64,
        merged_value: Value,
    },
    RejectStale {
        expected_version: u64,
        current_version: u64,
    },
    RequireLease {
        resource_key: String,
    },
    Escalate {
        expected_version: u64,
        current_version: u64,
        reason: String,
    },
}

impl StateConflictDecision {
    /// Converts `RejectStale` / `RequireLease` into their canonical retryable [`CoreError`] variants.
    pub fn into_apply_or_escalate(self) -> Result<Self, CoreError> {
        match self {
            Self::RejectStale {
                expected_version,
                current_version,
            } => Err(CoreError::StateConflict {
                expected_version,
                current_version,
                reason: "optimistic CAS version mismatch or non-mergeable field collision"
                    .to_string(),
            }),
            Self::RequireLease { resource_key } => Err(CoreError::LeaseRequired { resource_key }),
            other => Ok(other),
        }
    }
}

/// Parameters passed into pure [`evaluate_state_write`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateWriteEvaluationInput<'a> {
    pub scope: StateScope,
    pub scope_id: &'a str,
    pub key: &'a str,
    pub policy: ConflictPolicy,
    pub expected_version: u64,
    pub current_version: u64,
    pub current_value: Option<&'a Value>,
    pub incoming_value: &'a Value,
    pub base_value: Option<&'a Value>,
    pub caller_has_active_lease: bool,
}

/// Pure deterministic conflict resolver covering all 5 [`ConflictPolicy`] modes.
#[must_use]
pub fn evaluate_state_write(input: StateWriteEvaluationInput<'_>) -> StateConflictDecision {
    let next_ver = input.current_version.saturating_add(1);

    // `ExclusiveLock` ALWAYS requires an active lease held by the caller, even on expected_version match.
    if input.policy == ConflictPolicy::ExclusiveLock && !input.caller_has_active_lease {
        return StateConflictDecision::RequireLease {
            resource_key: exclusive_state_lease_key(input.scope, input.scope_id, input.key),
        };
    }

    if input.expected_version == input.current_version {
        return StateConflictDecision::Apply {
            new_version: next_ver,
            merged_value: input.incoming_value.clone(),
        };
    }

    match input.policy {
        ConflictPolicy::RejectStale | ConflictPolicy::ExclusiveLock => {
            StateConflictDecision::RejectStale {
                expected_version: input.expected_version,
                current_version: input.current_version,
            }
        }
        ConflictPolicy::SerializeQueue => {
            // Under SerializeQueue, the store already serialized writers through a per-key FIFO lock.
            // Any queued writer with `expected_version <= current_version` advances monotonically;
            // an impossible future `expected_version > current_version` is still rejected as stale.
            if input.expected_version < input.current_version {
                StateConflictDecision::Apply {
                    new_version: next_ver,
                    merged_value: input.incoming_value.clone(),
                }
            } else {
                StateConflictDecision::RejectStale {
                    expected_version: input.expected_version,
                    current_version: input.current_version,
                }
            }
        }
        ConflictPolicy::StructuredMerge => {
            if let Some(current_val) = input.current_value {
                if let Some(merged) = try_structured_merge(
                    input.base_value,
                    current_val,
                    input.incoming_value,
                ) {
                    return StateConflictDecision::Apply {
                        new_version: next_ver,
                        merged_value: merged,
                    };
                }
            }
            StateConflictDecision::RejectStale {
                expected_version: input.expected_version,
                current_version: input.current_version,
            }
        }
        ConflictPolicy::Escalate => StateConflictDecision::Escalate {
            expected_version: input.expected_version,
            current_version: input.current_version,
            reason: format!(
                "conflict on '{}.{}.{}': expected v{}, current v{} requires human/supervisor review",
                input.scope.as_str(),
                input.scope_id,
                input.key,
                input.expected_version,
                input.current_version
            ),
        },
    }
}

/// Deterministic object-level merge for `ConflictPolicy::StructuredMerge`.
///
/// - When `base` is provided (3-way merge): all three values must be JSON objects. Keys changed on
///   only one branch or identically on both branches merge cleanly; concurrent differing edits fail (`None`).
/// - When `base` is omitted (disjoint patch mode): `current` and `incoming` must both be JSON objects;
///   any key present in `incoming` that differs from an existing key in `current` fails (`None`).
fn try_structured_merge(base: Option<&Value>, current: &Value, incoming: &Value) -> Option<Value> {
    let curr_obj = current.as_object()?;
    let inc_obj = incoming.as_object()?;

    let mut out = Map::new();

    if let Some(base_val) = base {
        let base_obj = base_val.as_object()?;
        let mut keys = BTreeSet::new();
        keys.extend(base_obj.keys().cloned());
        keys.extend(curr_obj.keys().cloned());
        keys.extend(inc_obj.keys().cloned());

        for k in keys {
            let b = base_obj.get(&k);
            let c = curr_obj.get(&k);
            let i = inc_obj.get(&k);

            if c == i {
                if let Some(v) = c {
                    out.insert(k, v.clone());
                }
            } else if c == b {
                if let Some(v) = i {
                    out.insert(k, v.clone());
                }
            } else if i == b {
                if let Some(v) = c {
                    out.insert(k, v.clone());
                }
            } else {
                // Concurrent conflicting edits to the same key!
                return None;
            }
        }
    } else {
        out.clone_from(curr_obj);
        for (k, inc_v) in inc_obj {
            if let Some(curr_v) = curr_obj.get(k) {
                if curr_v != inc_v {
                    return None;
                }
            }
            out.insert(k.clone(), inc_v.clone());
        }
    }

    Some(Value::Object(out))
}

/// Pure TTL resource lease record (`REQ-TSK-007`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRecord {
    pub resource_key: String,
    pub workflow_id: WorkflowId,
    pub holder_task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub fencing_token: u64,
    pub acquired_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

/// Evaluates whether `(requester_task_id, requester_epoch)` can acquire `resource_key` at `now`,
/// returning the new monotonic `fencing_token` or `CoreError::LeaseHeld`.
pub fn can_acquire_lease(
    existing: Option<&LeaseRecord>,
    resource_key: &str,
    requester_task_id: TaskId,
    requester_epoch: AttemptEpoch,
    now: OffsetDateTime,
) -> Result<u64, CoreError> {
    let Some(curr) = existing else {
        return Ok(1);
    };

    if curr.expires_at <= now
        || (curr.holder_task_id == requester_task_id && curr.attempt_epoch == requester_epoch)
    {
        return curr
            .fencing_token
            .checked_add(1)
            .ok_or_else(|| CoreError::BudgetOverflow {
                reason: format!("lease fencing token overflow for '{resource_key}'"),
            });
    }

    Err(CoreError::LeaseHeld {
        resource_key: curr.resource_key.clone(),
        holder_task_id: curr.holder_task_id,
        expires_at: curr.expires_at,
    })
}

/// Validates that `(task_id, attempt_epoch)` currently holds a non-expired lease (for renew/release).
pub fn validate_lease_owner(
    existing: Option<&LeaseRecord>,
    resource_key: &str,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    now: OffsetDateTime,
) -> Result<(), CoreError> {
    let Some(curr) = existing else {
        return Err(CoreError::LeaseNotFound {
            resource_key: resource_key.to_string(),
        });
    };

    if curr.expires_at <= now {
        return Err(CoreError::LeaseNotHeld {
            resource_key: resource_key.to_string(),
            reason: format!("lease expired at {}", curr.expires_at),
        });
    }

    if curr.holder_task_id != task_id || curr.attempt_epoch != attempt_epoch {
        return Err(CoreError::LeaseNotHeld {
            resource_key: resource_key.to_string(),
            reason: format!(
                "held by ({}, epoch {}), caller was ({}, epoch {})",
                curr.holder_task_id, curr.attempt_epoch, task_id, attempt_epoch
            ),
        });
    }

    Ok(())
}
