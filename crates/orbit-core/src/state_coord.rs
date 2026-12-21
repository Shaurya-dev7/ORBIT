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

// ── Smart Shared-Memory Search & 1-Level Progressive Disclosure ───────────────

pub const MAX_STATE_SUMMARY_CHARS: usize = 512;
pub const MAX_STATE_TAGS: usize = 16;
pub const MAX_STATE_TAG_LEN: usize = 48;
pub const DEFAULT_STATE_SEARCH_LIMIT: usize = 10;
pub const MAX_STATE_SEARCH_LIMIT: usize = 50;
pub const MAX_STATE_SEARCHABLE_BYTES: usize = 8192;
pub const MAX_STATE_HYDRATE_TOP_K: usize = 16;
pub const DEFAULT_STATE_HYDRATE_BYTES: usize = 2048;
pub const MAX_STATE_HYDRATE_BYTES: usize = 16_384;

/// Validates and normalizes an optional 1-line progressive-disclosure summary (`<= 512` chars).
pub fn validate_state_summary(summary: Option<&str>) -> Result<Option<String>, CoreError> {
    let Some(raw) = summary else {
        return Ok(None);
    };
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return Ok(None);
    }
    let char_count = collapsed.chars().count();
    if char_count > MAX_STATE_SUMMARY_CHARS {
        return Err(CoreError::InvalidIdentifier {
            reason: format!(
                "state summary has {char_count} chars, exceeding max {MAX_STATE_SUMMARY_CHARS}"
            ),
        });
    }
    Ok(Some(collapsed))
}

/// Normalizes (`[a-z0-9_.:-]{1,48}`), deduplicates, and validates up to `16` shared-state tags.
pub fn validate_state_tags(tags: &[String]) -> Result<Vec<String>, CoreError> {
    let mut out = Vec::with_capacity(tags.len().min(MAX_STATE_TAGS));
    let mut seen = BTreeSet::new();
    for raw in tags {
        let norm = raw.trim().to_ascii_lowercase();
        if norm.is_empty() {
            continue;
        }
        if norm.len() > MAX_STATE_TAG_LEN {
            return Err(CoreError::InvalidIdentifier {
                reason: format!("state tag '{norm}' exceeds max length {MAX_STATE_TAG_LEN}"),
            });
        }
        if !norm
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        {
            return Err(CoreError::InvalidIdentifier {
                reason: format!(
                    "state tag '{norm}' contains invalid characters (allowed: [a-z0-9_.:-])"
                ),
            });
        }
        if seen.insert(norm.clone()) {
            out.push(norm);
            if out.len() > MAX_STATE_TAGS {
                return Err(CoreError::InvalidIdentifier {
                    reason: format!("state tags exceed max {MAX_STATE_TAGS}"),
                });
            }
        }
    }
    Ok(out)
}

/// Truncates `s` to at most `max_chars` Unicode scalar values without splitting UTF-8 codepoints.
fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    if max_chars <= 3 {
        return s.chars().take(max_chars).collect();
    }
    let mut out: String = s.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

/// Truncates `s` to at most `max_bytes` bytes on a valid UTF-8 character boundary.
fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Derives a deterministic, UTF-8-safe 1-line preview summary when a writer omits `summary`.
#[must_use]
pub fn derive_auto_summary(value_json: &str, max_chars: usize) -> String {
    let limit = if max_chars == 0 {
        MAX_STATE_SUMMARY_CHARS
    } else {
        max_chars
    };
    if let Ok(parsed) = serde_json::from_str::<Value>(value_json) {
        if let Some(s) = parsed.as_str() {
            let clean: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
            return truncate_chars(&clean, limit);
        }
        if let Some(obj) = parsed.as_object() {
            for preferred in ["summary", "title", "description", "message", "status"] {
                if let Some(Value::String(s)) = obj.get(preferred) {
                    let clean: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !clean.is_empty() {
                        return truncate_chars(&clean, limit);
                    }
                }
            }
        }
    }
    let clean: String = value_json.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&clean, limit)
}

fn collect_json_text(val: &Value, out: &mut String, max_bytes: usize) {
    if out.len() >= max_bytes {
        return;
    }
    match val {
        Value::Null => {}
        Value::Bool(b) => {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(if *b { "true" } else { "false" });
        }
        Value::Number(n) => {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&n.to_string());
        }
        Value::String(s) => {
            let clean: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
            if !clean.is_empty() {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&clean);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                if out.len() >= max_bytes {
                    break;
                }
                collect_json_text(item, out, max_bytes);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if out.len() >= max_bytes {
                    break;
                }
                if !k.trim().is_empty() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(k.trim());
                }
                collect_json_text(v, out, max_bytes);
            }
        }
    }
}

/// Builds bounded (`<= max_bytes`, UTF-8 safe) searchable plain text from key, summary, tags, and JSON preview.
#[must_use]
pub fn build_state_searchable_text(
    key: &str,
    summary: &str,
    tags: &[String],
    inline_preview_json: &str,
    max_bytes: usize,
) -> String {
    let cap = if max_bytes == 0 {
        MAX_STATE_SEARCHABLE_BYTES
    } else {
        max_bytes
    };
    let mut parts = Vec::new();
    if !key.trim().is_empty() {
        parts.push(key.trim().to_string());
    }
    if !summary.trim().is_empty() {
        parts.push(summary.trim().to_string());
    }
    if !tags.is_empty() {
        parts.push(tags.join(" "));
    }
    let mut body_text = String::new();
    if let Ok(parsed) = serde_json::from_str::<Value>(inline_preview_json) {
        collect_json_text(&parsed, &mut body_text, cap);
    } else {
        body_text = inline_preview_json
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
    }
    if !body_text.is_empty() {
        parts.push(body_text);
    }
    truncate_utf8_bytes(&parts.join(" "), cap)
}

/// Injection-proof SQLite FTS5 query sanitizer.
/// Extracts up to 16 alphanumeric/underscore terms (`<= 64` chars each) and wraps each in `"term"*`.
fn extract_search_tokens(raw: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    for ch in raw.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            if current.chars().count() < 64 {
                current.push(ch);
            }
        } else if !current.is_empty() {
            terms.push(std::mem::take(&mut current));
            if terms.len() >= 16 {
                break;
            }
        }
    }
    if !current.is_empty() && terms.len() < 16 {
        terms.push(current);
    }
    terms
}

/// Sanitizes an arbitrary user/agent search query into a safe SQLite FTS5
/// `MATCH` expression joined with `OR` (`"term1"* OR "term2"*`) so multi-term
/// queries return ranked partial matches via `bm25()`.
///
/// Returns `None` if the input contains no searchable tokens.
#[must_use]
pub fn sanitize_fts5_query(raw: &str) -> Option<String> {
    let terms = extract_search_tokens(raw);
    if terms.is_empty() {
        return None;
    }
    let formatted: Vec<String> = terms.into_iter().map(|t| format!("\"{t}\"*")).collect();
    Some(formatted.join(" OR "))
}

/// Sanitizes an arbitrary user/agent search query into a safe PostgreSQL
/// `to_tsquery('english', ...)` expression joined with `|` (`term1:* | term2:*`),
/// keeping strictly lowercase ASCII `[a-z0-9_]` tokens.
///
/// Returns `None` if the input contains no ASCII alphanumeric/`_` tokens.
#[must_use]
pub fn sanitize_pg_or_tsquery(raw: &str) -> Option<String> {
    let mut formatted = Vec::new();
    for token in extract_search_tokens(raw) {
        let ascii: String = token
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if !ascii.is_empty() {
            formatted.push(format!("{ascii}:*"));
        }
    }
    if formatted.is_empty() {
        None
    } else {
        Some(formatted.join(" | "))
    }
}

/// Normalized shared-memory search query parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateSearchQuery {
    pub query: String,
    #[serde(default)]
    pub scope_kind: Option<StateScope>,
    #[serde(default)]
    pub scope_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_search_limit")]
    pub limit: usize,
    #[serde(default = "default_true")]
    pub include_snippet: bool,
    #[serde(default)]
    pub include_expired: bool,
    #[serde(default)]
    pub hydrate_top_k: Option<usize>,
    #[serde(default)]
    pub max_hydrated_bytes: Option<usize>,
    #[serde(default)]
    pub query_embedding: Option<Vec<f32>>,
    #[serde(default)]
    pub rrf_k: Option<f64>,
}

const fn default_search_limit() -> usize {
    DEFAULT_STATE_SEARCH_LIMIT
}

const fn default_true() -> bool {
    true
}

impl StateSearchQuery {
    #[must_use]
    pub fn clamped_limit(&self) -> usize {
        self.limit.clamp(1, MAX_STATE_SEARCH_LIMIT)
    }

    #[must_use]
    pub fn clamped_hydrate_top_k(&self) -> usize {
        self.hydrate_top_k.unwrap_or(0).min(MAX_STATE_HYDRATE_TOP_K)
    }

    #[must_use]
    pub fn clamped_max_hydrated_bytes(&self) -> usize {
        self.max_hydrated_bytes
            .unwrap_or(DEFAULT_STATE_HYDRATE_BYTES)
            .clamp(64, MAX_STATE_HYDRATE_BYTES)
    }
}

/// Builds a bounded hydrated JSON value (and `truncated` flag) for 1-RTT 2-level retrieval.
///
/// If `value_json.len() <= cap`, parses and returns the full JSON value (`truncated = false`).
/// Otherwise returns a UTF-8-safe preview wrapper containing `{"_truncated": true, "preview": ..., "artifact_ref": ...}`.
#[must_use]
pub fn build_hydrated_state_preview(
    value_json: &str,
    max_bytes: usize,
    artifact_ref: Option<&str>,
) -> (Value, bool) {
    let cap = max_bytes.clamp(64, MAX_STATE_HYDRATE_BYTES);
    if value_json.len() <= cap {
        let val = serde_json::from_str::<Value>(value_json)
            .unwrap_or_else(|_| Value::String(value_json.to_string()));
        return (val, false);
    }
    let preview_cap = cap.saturating_sub(96).max(32);
    let preview = truncate_utf8_bytes(value_json, preview_cap);
    (
        serde_json::json!({
            "_truncated": true,
            "preview": preview,
            "artifact_ref": artifact_ref,
        }),
        true,
    )
}

/// Default per-task cap on automatic swarm discovery nudges to prevent prompt flooding.
pub const MAX_SWARM_AUTO_STEERS_PER_TASK: usize = 5;

/// Default maximum character length of a formatted swarm discovery directive.
pub const DEFAULT_SWARM_DISCOVERY_MAX_CHARS: usize = 1024;

/// Formats a bounded, UTF-8-safe `[ORBIT_SWARM_DISCOVERY ...]` directive for tail injection
/// into subscribed sibling tasks without breaking KV-cache prefixes.
#[must_use]
pub fn format_swarm_discovery_directive(
    topic: &str,
    sender_task_id: crate::ids::TaskId,
    payload: &Value,
    max_chars: usize,
) -> String {
    let cap = max_chars.clamp(128, 4096);
    let prefix = format!("[ORBIT_SWARM_DISCOVERY topic={topic} from={sender_task_id}] ");
    let raw = match payload {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let avail = cap.saturating_sub(prefix.chars().count());
    let body = if clean.chars().count() <= avail {
        clean
    } else {
        let take = avail.saturating_sub(3);
        let mut s: String = clean.chars().take(take).collect();
        s.push_str("...");
        s
    };
    format!("{prefix}{body}")
}
