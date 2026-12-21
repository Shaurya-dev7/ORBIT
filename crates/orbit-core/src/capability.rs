//! Default-deny capability grants, fail-closed normalization, and attenuated child delegation
//! (`REQ-SEC-002`, `REQ-SEC-004`, `REQ-SEC-005`, `REQ-SEC-006`).

use core::fmt;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::CoreError;
use crate::ids::GrantId;

/// Controls whether broad wildcards (e.g., `*`, `/*`, `server.*`) are permitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WildcardPolicy {
    /// Default-deny broad wildcards. Scoped segment prefixes like `/invoices/*` or
    /// `wf.research.*` are allowed; bare `*` or root `/*` are rejected.
    #[default]
    Deny,
    /// Explicitly opt in to broad wildcards (must be enabled by runtime policy).
    AllowExplicit,
}

/// Typed, scoped capability grant (`REQ-SEC-002`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Capability {
    Llm { model: String },
    McpTool { server: String, tool: String },
    FsRead { path_prefix: String },
    FsWrite { path_prefix: String },
    NetEgress { host: String },
    StateRead { namespace: String },
    StateWrite { namespace: String },
}

impl Capability {
    /// Validates and constructs an `llm:<model>` capability (supports provider-prefixed slugs like `nvidia/nemotron-3-ultra-550b-a55b`).
    pub fn llm(model: impl Into<String>, policy: WildcardPolicy) -> Result<Self, CoreError> {
        let model = model.into();
        validate_model_identifier(&model, policy)?;
        Ok(Self::Llm { model })
    }

    /// Validates and constructs an `mcp:<server>.<tool>` capability.
    pub fn mcp_tool(
        server: impl Into<String>,
        tool: impl Into<String>,
        policy: WildcardPolicy,
    ) -> Result<Self, CoreError> {
        let server = server.into();
        let tool = tool.into();
        validate_identifier(&server, "mcp server", policy)?;
        validate_identifier(&tool, "mcp tool", policy)?;
        Ok(Self::McpTool { server, tool })
    }

    /// Validates and constructs an `fs.read:<path_prefix>` capability.
    pub fn fs_read(
        path_prefix: impl Into<String>,
        policy: WildcardPolicy,
    ) -> Result<Self, CoreError> {
        let normalized = validate_fs_path(&path_prefix.into(), policy)?;
        Ok(Self::FsRead {
            path_prefix: normalized,
        })
    }

    /// Validates and constructs an `fs.write:<path_prefix>` capability.
    pub fn fs_write(
        path_prefix: impl Into<String>,
        policy: WildcardPolicy,
    ) -> Result<Self, CoreError> {
        let normalized = validate_fs_path(&path_prefix.into(), policy)?;
        Ok(Self::FsWrite {
            path_prefix: normalized,
        })
    }

    /// Validates and constructs a `net.egress:<host>` capability.
    pub fn net_egress(host: impl Into<String>, policy: WildcardPolicy) -> Result<Self, CoreError> {
        let host = host.into().to_ascii_lowercase();
        validate_host(&host, policy)?;
        Ok(Self::NetEgress { host })
    }

    /// Validates and constructs a `state.read:<namespace>` capability.
    pub fn state_read(
        namespace: impl Into<String>,
        policy: WildcardPolicy,
    ) -> Result<Self, CoreError> {
        let ns = validate_namespace(&namespace.into(), policy)?;
        Ok(Self::StateRead { namespace: ns })
    }

    /// Validates and constructs a `state.write:<namespace>` capability.
    pub fn state_write(
        namespace: impl Into<String>,
        policy: WildcardPolicy,
    ) -> Result<Self, CoreError> {
        let ns = validate_namespace(&namespace.into(), policy)?;
        Ok(Self::StateWrite { namespace: ns })
    }

    /// Returns the canonical string representation (e.g., `fs.read:/invoices/*`).
    #[must_use]
    pub fn canonical(&self) -> String {
        match self {
            Self::Llm { model } => format!("llm:{model}"),
            Self::McpTool { server, tool } => format!("mcp:{server}.{tool}"),
            Self::FsRead { path_prefix } => format!("fs.read:{path_prefix}"),
            Self::FsWrite { path_prefix } => format!("fs.write:{path_prefix}"),
            Self::NetEgress { host } => format!("net.egress:{host}"),
            Self::StateRead { namespace } => format!("state.read:{namespace}"),
            Self::StateWrite { namespace } => format!("state.write:{namespace}"),
        }
    }

    /// Returns `true` if `self` (parent/grant) strictly covers `child` (request/delegation).
    ///
    /// Note: `FsWrite` never subsumes `FsRead` (and vice-versa); `StateWrite` never subsumes
    /// `StateRead`. Cross-variant subsumption is always `false`.
    #[must_use]
    pub fn subsumes(&self, child: &Self) -> bool {
        match (self, child) {
            (Self::Llm { model: p }, Self::Llm { model: c }) => p == "*" || p == c,
            (
                Self::McpTool {
                    server: ps,
                    tool: pt,
                },
                Self::McpTool {
                    server: cs,
                    tool: ct,
                },
            ) => (ps == "*" || ps == cs) && (pt == "*" || pt == ct),
            (Self::FsRead { path_prefix: p }, Self::FsRead { path_prefix: c })
            | (Self::FsWrite { path_prefix: p }, Self::FsWrite { path_prefix: c }) => {
                fs_prefix_subsumes(p, c)
            }
            (Self::NetEgress { host: p }, Self::NetEgress { host: c }) => p == "*" || p == c,
            (Self::StateRead { namespace: p }, Self::StateRead { namespace: c })
            | (Self::StateWrite { namespace: p }, Self::StateWrite { namespace: c }) => {
                namespace_subsumes(p, c)
            }
            _ => false,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical())
    }
}

fn reject_common_hazards(raw: &str, label: &str) -> Result<(), CoreError> {
    if raw.is_empty() {
        return Err(CoreError::InvalidCapability {
            reason: format!("{label} cannot be empty"),
        });
    }
    if raw.contains('\0') {
        return Err(CoreError::InvalidCapability {
            reason: format!("{label} contains null byte"),
        });
    }
    if raw.contains('\\') {
        return Err(CoreError::InvalidCapability {
            reason: format!("{label} contains forbidden backslash"),
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(CoreError::InvalidCapability {
            reason: format!("{label} contains control characters"),
        });
    }
    let lower = raw.to_ascii_lowercase();
    if lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return Err(CoreError::InvalidCapability {
            reason: format!("{label} contains forbidden percent-encoded traversal/separator"),
        });
    }
    if raw.contains("..") {
        return Err(CoreError::InvalidCapability {
            reason: format!("{label} contains forbidden '..' traversal sequence"),
        });
    }
    Ok(())
}

fn validate_model_identifier(raw: &str, policy: WildcardPolicy) -> Result<(), CoreError> {
    reject_common_hazards(raw, "llm model")?;
    if raw.chars().any(char::is_whitespace)
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains("//")
    {
        return Err(CoreError::InvalidCapability {
            reason: format!("llm model '{raw}' contains whitespace or invalid '/'"),
        });
    }
    if raw == "*" && policy != WildcardPolicy::AllowExplicit {
        return Err(CoreError::InvalidCapability {
            reason: "broad wildcard '*' is disallowed for llm model without AllowExplicit"
                .to_string(),
        });
    }
    if raw != "*" && raw.contains('*') {
        return Err(CoreError::InvalidCapability {
            reason: format!("partial wildcard in llm model '{raw}' is not supported"),
        });
    }
    Ok(())
}

fn validate_identifier(raw: &str, label: &str, policy: WildcardPolicy) -> Result<(), CoreError> {
    reject_common_hazards(raw, label)?;
    if raw.chars().any(char::is_whitespace) || raw.contains('/') {
        return Err(CoreError::InvalidCapability {
            reason: format!("{label} '{raw}' contains whitespace or '/'"),
        });
    }
    if raw == "*" && policy != WildcardPolicy::AllowExplicit {
        return Err(CoreError::InvalidCapability {
            reason: format!("broad wildcard '*' is disallowed for {label} without AllowExplicit"),
        });
    }
    if raw != "*" && raw.contains('*') {
        return Err(CoreError::InvalidCapability {
            reason: format!("partial wildcard in {label} '{raw}' is not supported"),
        });
    }
    Ok(())
}

fn validate_host(raw: &str, policy: WildcardPolicy) -> Result<(), CoreError> {
    reject_common_hazards(raw, "net.egress host")?;
    if raw.chars().any(char::is_whitespace) || raw.contains('/') {
        return Err(CoreError::InvalidCapability {
            reason: format!("net.egress host '{raw}' contains whitespace or '/'"),
        });
    }
    if raw == "*" {
        if policy != WildcardPolicy::AllowExplicit {
            return Err(CoreError::InvalidCapability {
                reason: "broad wildcard '*' is disallowed for net.egress without AllowExplicit"
                    .into(),
            });
        }
        return Ok(());
    }
    if raw.contains('*') {
        return Err(CoreError::InvalidCapability {
            reason: format!("wildcard host '{raw}' is disallowed"),
        });
    }
    Ok(())
}

fn validate_fs_path(raw: &str, policy: WildcardPolicy) -> Result<String, CoreError> {
    reject_common_hazards(raw, "fs path")?;
    if !raw.starts_with('/') {
        return Err(CoreError::InvalidCapability {
            reason: format!("fs path '{raw}' must be absolute (start with '/')"),
        });
    }
    if raw.contains("//") {
        return Err(CoreError::InvalidCapability {
            reason: format!("fs path '{raw}' contains duplicate '//'"),
        });
    }

    let (base, is_wildcard) = if let Some(stripped) = raw.strip_suffix("/*") {
        (stripped, true)
    } else if raw.contains('*') {
        return Err(CoreError::InvalidCapability {
            reason: format!("fs path '{raw}' may only use '*' as a trailing '/*' segment"),
        });
    } else {
        (raw, false)
    };

    if is_wildcard && base.is_empty() && policy != WildcardPolicy::AllowExplicit {
        return Err(CoreError::InvalidCapability {
            reason: "root wildcard '/*' is disallowed without AllowExplicit".into(),
        });
    }

    // Validate every path segment: reject '.' and empty segments (except root '/').
    if base.is_empty() {
        // Only possible for "/" or "/*"
        return Ok(if is_wildcard {
            "/*".to_string()
        } else {
            "/".to_string()
        });
    }

    if base.len() > 1 && base.ends_with('/') {
        return Err(CoreError::InvalidCapability {
            reason: format!("fs path '{raw}' must not have a trailing '/'"),
        });
    }

    for seg in base.split('/').skip(1) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(CoreError::InvalidCapability {
                reason: format!("fs path '{raw}' contains invalid segment '{seg}'"),
            });
        }
    }

    Ok(raw.to_string())
}

fn fs_prefix_subsumes(parent: &str, child: &str) -> bool {
    if parent == child {
        return true;
    }
    let Some(parent_base) = parent.strip_suffix("/*") else {
        return false;
    };
    if parent_base.is_empty() {
        // Parent is "/*" (only constructible with AllowExplicit).
        return child.starts_with('/');
    }
    let child_base = child.strip_suffix("/*").unwrap_or(child);
    child_base == parent_base || child_base.starts_with(&format!("{parent_base}/"))
}

fn validate_namespace(raw: &str, policy: WildcardPolicy) -> Result<String, CoreError> {
    reject_common_hazards(raw, "state namespace")?;
    if raw.chars().any(char::is_whitespace) || raw.contains('/') {
        return Err(CoreError::InvalidCapability {
            reason: format!("state namespace '{raw}' contains whitespace or '/'"),
        });
    }
    if raw == "*" {
        if policy != WildcardPolicy::AllowExplicit {
            return Err(CoreError::InvalidCapability {
                reason:
                    "broad wildcard '*' is disallowed for state namespace without AllowExplicit"
                        .into(),
            });
        }
        return Ok(raw.to_string());
    }

    let base = if let Some(stripped) = raw.strip_suffix(".*") {
        if stripped.is_empty() {
            return Err(CoreError::InvalidCapability {
                reason: format!("state namespace '{raw}' has empty prefix before '.*'"),
            });
        }
        stripped
    } else if raw.contains('*') {
        return Err(CoreError::InvalidCapability {
            reason: format!("state namespace '{raw}' may only use '*' as a trailing '.*' segment"),
        });
    } else {
        raw
    };

    for seg in base.split('.') {
        if seg.is_empty() {
            return Err(CoreError::InvalidCapability {
                reason: format!("state namespace '{raw}' contains empty '.' segment"),
            });
        }
    }

    Ok(raw.to_string())
}

fn namespace_subsumes(parent: &str, child: &str) -> bool {
    if parent == "*" || parent == child {
        return true;
    }
    let Some(parent_base) = parent.strip_suffix(".*") else {
        return false;
    };
    let child_base = child.strip_suffix(".*").unwrap_or(child);
    child_base == parent_base || child_base.starts_with(&format!("{parent_base}."))
}

/// An explicit, expiring, revocable capability grant, with optional frozen parameter bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityGrant {
    pub id: GrantId,
    pub capability: Capability,
    pub expires_at: OffsetDateTime,
    pub revoked: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bound_params: BTreeMap<String, serde_json::Value>,
}

impl CapabilityGrant {
    #[must_use]
    pub fn new(id: GrantId, capability: Capability, expires_at: OffsetDateTime) -> Self {
        Self {
            id,
            capability,
            expires_at,
            revoked: false,
            bound_params: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_bound_params(mut self, bound_params: BTreeMap<String, serde_json::Value>) -> Self {
        self.bound_params = bound_params;
        self
    }
}

/// Verifies that `actual_args` matches every frozen key/value pair in `grant.bound_params`.
pub fn verify_bound_params(
    grant: &CapabilityGrant,
    actual_args: &serde_json::Value,
) -> Result<(), CoreError> {
    if grant.bound_params.is_empty() {
        return Ok(());
    }
    let Some(obj) = actual_args.as_object() else {
        return Err(CoreError::ParameterBindingViolation {
            reason: "tool arguments must be a JSON object when capability has bound_params"
                .to_string(),
        });
    };
    for (k, expected) in &grant.bound_params {
        match obj.get(k) {
            Some(actual) if actual == expected => {}
            Some(actual) => {
                return Err(CoreError::ParameterBindingViolation {
                    reason: format!(
                        "parameter '{k}' is bound to {expected} by capability grant {}, got {actual}",
                        grant.id
                    ),
                });
            }
            None => {
                return Err(CoreError::ParameterBindingViolation {
                    reason: format!(
                        "missing bound parameter '{k}' required by capability grant {}",
                        grant.id
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Structured audit verdict returned by [`CapabilitySet::authorize`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum AuthorizationDecision {
    Allowed {
        grant_id: GrantId,
        capability: String,
    },
    Denied {
        code: String,
        reason: String,
    },
}

impl AuthorizationDecision {
    /// Returns `true` if authorization succeeded.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed { .. })
    }

    /// Returns the matching `GrantId` when allowed.
    #[must_use]
    pub const fn grant_id(&self) -> Option<GrantId> {
        match self {
            Self::Allowed { grant_id, .. } => Some(*grant_id),
            Self::Denied { .. } => None,
        }
    }
}

/// Default-deny collection of capability grants for an Agent or Task.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CapabilitySet {
    grants: BTreeMap<GrantId, CapabilityGrant>,
}

impl CapabilitySet {
    /// Creates an empty (default-deny) [`CapabilitySet`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a [`CapabilityGrant`]. Rejects duplicate `GrantId`s.
    pub fn insert(&mut self, grant: CapabilityGrant) -> Result<(), CoreError> {
        if self.grants.contains_key(&grant.id) {
            return Err(CoreError::InvalidCapability {
                reason: format!("duplicate capability grant id {}", grant.id),
            });
        }
        self.grants.insert(grant.id, grant);
        Ok(())
    }

    /// Returns an iterator over all grants in deterministic `GrantId` order.
    pub fn grants(&self) -> impl Iterator<Item = &CapabilityGrant> {
        self.grants.values()
    }

    /// Live-revokes a grant by `GrantId` (`REQ-SEC-005`).
    pub fn revoke(&mut self, grant_id: GrantId) -> Result<(), CoreError> {
        let Some(grant) = self.grants.get_mut(&grant_id) else {
            return Err(CoreError::CapabilityDenied {
                reason: format!("unknown capability grant {grant_id}"),
            });
        };
        grant.revoked = true;
        Ok(())
    }

    /// Evaluates `request` against active, non-expired grants at timestamp `now` (`REQ-SEC-002`).
    #[must_use]
    pub fn authorize(&self, request: &Capability, now: OffsetDateTime) -> AuthorizationDecision {
        let mut saw_revoked = false;
        let mut saw_expired = false;

        for grant in self.grants.values() {
            if !grant.capability.subsumes(request) {
                continue;
            }
            if grant.revoked {
                saw_revoked = true;
                continue;
            }
            if now >= grant.expires_at {
                saw_expired = true;
                continue;
            }
            return AuthorizationDecision::Allowed {
                grant_id: grant.id,
                capability: grant.capability.canonical(),
            };
        }

        if saw_revoked {
            AuthorizationDecision::Denied {
                code: "CAPABILITY_REVOKED".to_string(),
                reason: format!("matching grant for {} was revoked", request.canonical()),
            }
        } else if saw_expired {
            AuthorizationDecision::Denied {
                code: "CAPABILITY_EXPIRED".to_string(),
                reason: format!("matching grant for {} expired", request.canonical()),
            }
        } else {
            AuthorizationDecision::Denied {
                code: "CAPABILITY_DENIED".to_string(),
                reason: format!("no grant covers {}", request.canonical()),
            }
        }
    }

    /// Returns the first active, non-revoked, non-expired grant subsuming `request`.
    #[must_use]
    pub fn matching_grant(
        &self,
        request: &Capability,
        now: OffsetDateTime,
    ) -> Option<&CapabilityGrant> {
        self.grants
            .values()
            .find(|g| g.capability.subsumes(request) && !g.revoked && now < g.expires_at)
    }

    /// Attenuated child delegation (`REQ-SEC-004`, Invariant 6).
    ///
    /// Succeeds iff every `(child_grant_id, child_cap)` is subsumed by an active, non-revoked
    /// parent grant at `now` AND `child_expires_at <= matching_parent.expires_at`.
    /// Preserves all parent `bound_params` on delegated child grants.
    pub fn delegate(
        &self,
        requested_caps: &[(GrantId, Capability)],
        child_expires_at: OffsetDateTime,
        now: OffsetDateTime,
    ) -> Result<Self, CoreError> {
        let with_bindings: Vec<(GrantId, Capability, BTreeMap<String, serde_json::Value>)> =
            requested_caps
                .iter()
                .map(|(id, cap)| (*id, cap.clone(), BTreeMap::new()))
                .collect();
        self.delegate_with_bindings(&with_bindings, child_expires_at, now)
    }

    /// Attenuated child delegation enforcing strict `bound_params` preservation:
    /// a child grant MUST preserve every parent `bound_params` entry with the exact same value
    /// (and may add stricter bindings, never drop or alter parent bindings).
    pub fn delegate_with_bindings(
        &self,
        requested_caps: &[(GrantId, Capability, BTreeMap<String, serde_json::Value>)],
        child_expires_at: OffsetDateTime,
        now: OffsetDateTime,
    ) -> Result<Self, CoreError> {
        let mut child_set = Self::new();

        for (child_id, child_cap, extra_bindings) in requested_caps {
            let mut matched_parent: Option<&CapabilityGrant> = None;
            let mut matched_subsumed = false;

            for parent in self.grants.values() {
                if !parent.capability.subsumes(child_cap) {
                    continue;
                }
                matched_subsumed = true;
                if parent.revoked || now >= parent.expires_at {
                    continue;
                }
                if child_expires_at <= parent.expires_at {
                    matched_parent = Some(parent);
                    break;
                }
            }

            let Some(parent) = matched_parent else {
                let reason = if matched_subsumed {
                    format!(
                        "delegation for {} rejected: parent grant revoked/expired or child expiry exceeds parent",
                        child_cap.canonical()
                    )
                } else {
                    format!(
                        "delegation for {} exceeds parent capability ceiling",
                        child_cap.canonical()
                    )
                };
                return Err(CoreError::CapabilityEscalation { reason });
            };

            let mut merged_bindings = parent.bound_params.clone();
            for (k, v) in extra_bindings {
                if let Some(parent_v) = parent.bound_params.get(k) {
                    if parent_v != v {
                        return Err(CoreError::CapabilityEscalation {
                            reason: format!(
                                "delegation for {} cannot alter parent bound parameter '{k}'",
                                child_cap.canonical()
                            ),
                        });
                    }
                }
                merged_bindings.insert(k.clone(), v.clone());
            }

            child_set.insert(CapabilityGrant {
                id: *child_id,
                capability: child_cap.clone(),
                expires_at: child_expires_at,
                revoked: false,
                bound_params: merged_bindings,
            })?;
        }

        Ok(child_set)
    }
}
