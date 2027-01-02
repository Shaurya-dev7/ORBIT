//! Pure content-addressed Worker Card schema, RFC-8785 digest, kernel lowering compiler,
//! and A2A discovery projection (`orbit-core`, zero I/O, zero system clock).

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::budget::NanoUsd;
use crate::capability::{Capability, CapabilityGrant, CapabilitySet, WildcardPolicy};
use crate::context_builder::sha256_hex;
use crate::error::CoreError;
use crate::ids::{ContentDigest, GrantId, WorkerCardId};
use crate::receipt::canonicalize_json_rfc8785;
use crate::workspace_coord::{WorkspaceEnforcementPolicy, WorkspaceId};

/// Canonical schema version for compiled Worker Cards.
pub const WORKER_CARD_SCHEMA_VERSION: &str = "orbit.worker_card.v1";

/// Domain separator prefixed before RFC-8785 canonical JSON when hashing a Worker Card.
pub const WORKER_CARD_DIGEST_DOMAIN: &[u8] = b"orbit-worker-card-v1\0";

/// Trust tier assigned per `(tenant_id, card_digest, action_risk_class)`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TrustTier {
    #[default]
    Manual,
    Assisted,
    Scheduled,
    Quarantined,
}

impl TrustTier {
    /// Canonical lowercase wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Assisted => "assisted",
            Self::Scheduled => "scheduled",
            Self::Quarantined => "quarantined",
        }
    }

    /// Parses canonical lowercase wire string strictly.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "manual" => Ok(Self::Manual),
            "assisted" => Ok(Self::Assisted),
            "scheduled" => Ok(Self::Scheduled),
            "quarantined" => Ok(Self::Quarantined),
            _ => Err(CoreError::WorkerCardInvalid {
                reason: format!("unknown trust tier '{raw}'"),
            }),
        }
    }
}

impl fmt::Display for TrustTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Risk classification for actions executed by a Worker Card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionRiskClass {
    ReadOnly,
    ReversibleNarrow,
    ReversibleWide,
    IrreversibleNarrow,
    IrreversibleWide,
}

impl ActionRiskClass {
    /// All 5 risk classes in deterministic ascending order.
    pub const ALL: [Self; 5] = [
        Self::ReadOnly,
        Self::ReversibleNarrow,
        Self::ReversibleWide,
        Self::IrreversibleNarrow,
        Self::IrreversibleWide,
    ];

    /// Canonical lowercase wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReversibleNarrow => "reversible_narrow",
            Self::ReversibleWide => "reversible_wide",
            Self::IrreversibleNarrow => "irreversible_narrow",
            Self::IrreversibleWide => "irreversible_wide",
        }
    }

    /// Parses canonical lowercase wire string strictly.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "read_only" => Ok(Self::ReadOnly),
            "reversible_narrow" => Ok(Self::ReversibleNarrow),
            "reversible_wide" => Ok(Self::ReversibleWide),
            "irreversible_narrow" => Ok(Self::IrreversibleNarrow),
            "irreversible_wide" => Ok(Self::IrreversibleWide),
            _ => Err(CoreError::WorkerCardInvalid {
                reason: format!("unknown action risk class '{raw}'"),
            }),
        }
    }

    /// Maximum trust tier ever permitted for this risk class.
    /// `IrreversibleWide` is permanently capped at `Assisted` (never `Scheduled`).
    #[must_use]
    pub const fn max_allowed_trust_tier(self) -> TrustTier {
        match self {
            Self::IrreversibleWide => TrustTier::Assisted,
            Self::ReadOnly
            | Self::ReversibleNarrow
            | Self::ReversibleWide
            | Self::IrreversibleNarrow => TrustTier::Scheduled,
        }
    }
}

impl fmt::Display for ActionRiskClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle status of a registered Worker Card version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerCardStatus {
    #[default]
    Active,
    Revoked,
}

impl WorkerCardStatus {
    /// Canonical lowercase wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Revoked => "revoked",
        }
    }

    /// Parses canonical lowercase wire string strictly.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "active" => Ok(Self::Active),
            "revoked" => Ok(Self::Revoked),
            _ => Err(CoreError::WorkerCardInvalid {
                reason: format!("unknown worker card status '{raw}'"),
            }),
        }
    }
}

impl fmt::Display for WorkerCardStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Access mode for workspace and memory mounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountAccess {
    ReadOnly,
    ReadWrite,
}

/// Workspace path mount declared by a Worker Card.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WorkspaceMountSpec {
    #[serde(default)]
    pub workspace_id: Option<WorkspaceId>,
    pub path_globs: Vec<String>,
    pub access: MountAccess,
}

/// State/memory namespace mount declared by a Worker Card.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MemoryNamespaceMount {
    /// `workflow` | `project` | `tenant`
    pub scope: String,
    pub namespace_prefix: String,
    pub access: MountAccess,
}

/// Pinned MCP tool binding whose schema SHA-256 contributes to `card_digest`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PinnedMcpTool {
    pub tool_id: String,
    pub schema_sha256: ContentDigest,
    pub action_risk_class: ActionRiskClass,
}

/// Required check enforced by a Worker Card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredCheckSpec {
    pub check_id: String,
    /// `deterministic_test` | `schema_check` | `taint_clean` | `cross_family_verifier` | `signed_receipt`
    pub kind: String,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub config: Value,
}

const fn default_true() -> bool {
    true
}

/// Declarative, Git-versionable Worker Card manifest (`orbit.worker_card.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerCardManifest {
    pub schema_version: String,
    pub slug: String,
    pub display_name: String,
    pub harness_kind: String,
    pub model_pin: String,
    pub max_budget_nano_usd: NanoUsd,
    pub max_steps: u32,
    #[serde(default)]
    pub sandbox_enforcement_policy: WorkspaceEnforcementPolicy,
    #[serde(default)]
    pub workspace_mounts: Vec<WorkspaceMountSpec>,
    #[serde(default)]
    pub memory_mounts: Vec<MemoryNamespaceMount>,
    #[serde(default)]
    pub tool_scopes: Vec<String>,
    #[serde(default)]
    pub pinned_mcp_tools: Vec<PinnedMcpTool>,
    #[serde(default)]
    pub action_risk_map: BTreeMap<String, ActionRiskClass>,
    #[serde(default)]
    pub schedule_eligible: bool,
    #[serde(default)]
    pub required_checks: Vec<RequiredCheckSpec>,
    pub verifier_policy_hash: ContentDigest,
}

/// Deterministically lowered kernel policy derived from a [`WorkerCardManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledWorkerPolicy {
    pub card_digest: ContentDigest,
    pub capabilities: Vec<Capability>,
    pub budget_cap_nano_usd: NanoUsd,
    pub max_steps: u32,
    pub sandbox_policy: WorkspaceEnforcementPolicy,
    pub action_risk_classes: BTreeMap<String, ActionRiskClass>,
    pub max_allowed_trust_tier_by_risk: BTreeMap<ActionRiskClass, TrustTier>,
}

impl CompiledWorkerPolicy {
    /// Materializes a live kernel [`CapabilitySet`] with explicit grants scoped to `expires_at`.
    pub fn build_capability_set(
        &self,
        seed_namespace: &str,
        expires_at: OffsetDateTime,
    ) -> Result<CapabilitySet, CoreError> {
        let mut set = CapabilitySet::new();
        for (idx, cap) in self.capabilities.iter().enumerate() {
            let grant_seed = format!(
                "{seed_namespace}:{}:{idx}:{}",
                self.card_digest,
                cap.canonical()
            );
            let digest_hex = sha256_hex(grant_seed.as_bytes());
            let uuid_bytes = decode_hex_16(&digest_hex[..32]).unwrap_or([idx as u8; 16]);
            let grant_id = GrantId::from_uuid(Uuid::from_bytes(uuid_bytes));
            set.insert(CapabilityGrant {
                id: grant_id,
                capability: cap.clone(),
                expires_at,
                revoked: false,
                bound_params: BTreeMap::new(),
            })?;
        }
        Ok(set)
    }

    /// Returns a [`CapabilitySet`] suitable for offline validation/authorization checks.
    pub fn to_capability_set(&self, now: OffsetDateTime) -> Result<CapabilitySet, CoreError> {
        self.build_capability_set("card-compile", now + Duration::days(3650))
    }
}

/// Validates a declarative [`WorkerCardManifest`] fail-closed.
pub fn validate_worker_card(manifest: &WorkerCardManifest) -> Result<(), CoreError> {
    if manifest.schema_version != WORKER_CARD_SCHEMA_VERSION {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!(
                "unsupported schema_version '{}', expected '{}'",
                manifest.schema_version, WORKER_CARD_SCHEMA_VERSION
            ),
        });
    }
    validate_slug(&manifest.slug)?;
    if manifest.display_name.trim().is_empty() {
        return Err(CoreError::WorkerCardInvalid {
            reason: "display_name must not be empty".to_string(),
        });
    }
    if manifest.harness_kind.trim().is_empty() {
        return Err(CoreError::WorkerCardInvalid {
            reason: "harness_kind must not be empty".to_string(),
        });
    }
    let model = manifest.model_pin.trim();
    if model.is_empty() || model.contains('*') || model.eq_ignore_ascii_case("latest") {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!("model_pin '{model}' must be an explicit pinned model identifier"),
        });
    }
    if manifest.max_budget_nano_usd.as_u64() == 0 {
        return Err(CoreError::WorkerCardInvalid {
            reason: "max_budget_nano_usd must be > 0".to_string(),
        });
    }
    if manifest.max_steps == 0 {
        return Err(CoreError::WorkerCardInvalid {
            reason: "max_steps must be >= 1".to_string(),
        });
    }

    for mount in &manifest.workspace_mounts {
        if mount.path_globs.is_empty() {
            return Err(CoreError::WorkerCardInvalid {
                reason: "workspace_mount.path_globs must not be empty".to_string(),
            });
        }
        for glob in &mount.path_globs {
            validate_mount_glob(glob)?;
        }
    }

    for mem in &manifest.memory_mounts {
        if !matches!(mem.scope.as_str(), "workflow" | "project" | "tenant") {
            return Err(CoreError::WorkerCardInvalid {
                reason: format!(
                    "invalid memory_mount.scope '{}'; expected workflow|project|tenant",
                    mem.scope
                ),
            });
        }
        let ns = mem.namespace_prefix.trim();
        if ns.is_empty() || ns == "*" {
            return Err(CoreError::WorkerCardInvalid {
                reason: format!("memory_mount.namespace_prefix '{ns}' is too broad or empty"),
            });
        }
    }

    for scope in &manifest.tool_scopes {
        let trimmed = scope.trim();
        if trimmed.is_empty() {
            return Err(CoreError::WorkerCardInvalid {
                reason: "tool_scopes must not contain empty entries".to_string(),
            });
        }
        if is_forbidden_wildcard_scope(trimmed) {
            return Err(CoreError::WorkerCardInvalid {
                reason: format!(
                    "wildcard privilege escalation forbidden in tool_scope '{trimmed}'"
                ),
            });
        }
        // Validate it lowers cleanly into a kernel Capability
        let _ = parse_tool_scope_to_capability(trimmed)?;
    }

    let mut seen_tools = BTreeSet::new();
    for tool in &manifest.pinned_mcp_tools {
        let tid = tool.tool_id.trim();
        if tid.is_empty() {
            return Err(CoreError::WorkerCardInvalid {
                reason: "pinned_mcp_tools.tool_id must not be empty".to_string(),
            });
        }
        if !seen_tools.insert(tid.to_string()) {
            return Err(CoreError::WorkerCardInvalid {
                reason: format!("duplicate tool_id '{tid}' in pinned_mcp_tools"),
            });
        }
    }

    for check in &manifest.required_checks {
        if check.check_id.trim().is_empty() {
            return Err(CoreError::WorkerCardInvalid {
                reason: "required_checks.check_id must not be empty".to_string(),
            });
        }
        if !matches!(
            check.kind.as_str(),
            "deterministic_test"
                | "schema_check"
                | "taint_clean"
                | "cross_family_verifier"
                | "signed_receipt"
        ) {
            return Err(CoreError::WorkerCardInvalid {
                reason: format!("unknown required_checks.kind '{}'", check.kind),
            });
        }
    }

    if manifest.schedule_eligible && manifest.required_checks.is_empty() {
        return Err(CoreError::WorkerCardInvalid {
            reason: "schedule_eligible=true requires at least one required_check".to_string(),
        });
    }

    Ok(())
}

fn validate_slug(slug: &str) -> Result<(), CoreError> {
    let bytes = slug.as_bytes();
    if bytes.len() < 2 || bytes.len() > 63 {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!("slug '{slug}' must be 2..=63 characters"),
        });
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!("slug '{slug}' must start with [a-z0-9]"),
        });
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!("slug '{slug}' must match [a-z0-9][a-z0-9_-]{{1,62}}"),
        });
    }
    Ok(())
}

fn validate_mount_glob(raw: &str) -> Result<(), CoreError> {
    let glob = raw.trim();
    if glob.is_empty() {
        return Err(CoreError::WorkerCardInvalid {
            reason: "workspace mount glob must not be empty".to_string(),
        });
    }
    if glob.starts_with('/') || glob.starts_with('\\') || glob.contains('\\') {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!("workspace mount glob '{glob}' must be relative with '/' separators"),
        });
    }
    // Reject Windows drive prefixes like C:/...
    if glob.len() >= 2 && glob.as_bytes()[0].is_ascii_alphabetic() && glob.as_bytes()[1] == b':' {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!("workspace mount glob '{glob}' must not contain a drive prefix"),
        });
    }
    if glob == "*" || glob == "**" || glob == "/**" {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!("workspace mount glob '{glob}' is overly broad"),
        });
    }
    let lower = glob.to_ascii_lowercase();
    for seg in lower.split('/') {
        if seg == ".." || seg == ".git" {
            return Err(CoreError::WorkerCardInvalid {
                reason: format!("workspace mount glob '{glob}' contains forbidden segment '{seg}'"),
            });
        }
    }
    Ok(())
}

fn is_forbidden_wildcard_scope(scope: &str) -> bool {
    matches!(
        scope,
        "*" | "fs.write:*"
            | "fs.write:/*"
            | "fs.write:**"
            | "fs.read:*"
            | "fs.read:/*"
            | "exec:*"
            | "net.egress:*"
            | "mcp:*"
            | "mcp:*.*"
    )
}

fn normalize_manifest_for_digest(manifest: &WorkerCardManifest) -> Value {
    let mut workspace_mounts: Vec<WorkspaceMountSpec> = manifest
        .workspace_mounts
        .iter()
        .cloned()
        .map(|mut m| {
            m.path_globs.sort();
            m.path_globs.dedup();
            m
        })
        .collect();
    workspace_mounts.sort();

    let mut memory_mounts = manifest.memory_mounts.clone();
    memory_mounts.sort();

    let mut tool_scopes = manifest.tool_scopes.clone();
    tool_scopes.sort();
    tool_scopes.dedup();

    let mut pinned_mcp_tools = manifest.pinned_mcp_tools.clone();
    pinned_mcp_tools.sort();

    let mut required_checks = manifest.required_checks.clone();
    required_checks.sort_by(|a, b| {
        a.check_id
            .cmp(&b.check_id)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.required.cmp(&b.required))
            .then_with(|| {
                canonicalize_json_rfc8785(&a.config).cmp(&canonicalize_json_rfc8785(&b.config))
            })
    });

    json!({
        "schema_version": manifest.schema_version,
        "slug": manifest.slug,
        "display_name": manifest.display_name.trim(),
        "harness_kind": manifest.harness_kind.trim(),
        "model_pin": manifest.model_pin.trim(),
        "max_budget_nano_usd": manifest.max_budget_nano_usd,
        "max_steps": manifest.max_steps,
        "sandbox_enforcement_policy": manifest.sandbox_enforcement_policy,
        "workspace_mounts": workspace_mounts,
        "memory_mounts": memory_mounts,
        "tool_scopes": tool_scopes,
        "pinned_mcp_tools": pinned_mcp_tools,
        "action_risk_map": manifest.action_risk_map,
        "schedule_eligible": manifest.schedule_eligible,
        "required_checks": required_checks,
        "verifier_policy_hash": manifest.verifier_policy_hash,
    })
}

/// Computes the deterministic RFC-8785 SHA-256 content-addressed digest of a [`WorkerCardManifest`].
#[must_use]
pub fn compute_worker_card_digest(manifest: &WorkerCardManifest) -> ContentDigest {
    let normalized = normalize_manifest_for_digest(manifest);
    let canonical = canonicalize_json_rfc8785(&normalized);
    let mut bytes = Vec::with_capacity(WORKER_CARD_DIGEST_DOMAIN.len() + canonical.len());
    bytes.extend_from_slice(WORKER_CARD_DIGEST_DOMAIN);
    bytes.extend_from_slice(canonical.as_bytes());
    let hex = sha256_hex(&bytes);
    // sha256_hex always returns 64 lowercase hex chars.
    ContentDigest::new(hex).expect("sha256 hex digest is always valid")
}

/// Lowers a single `tool_scope` string into an existing ORBIT kernel [`Capability`].
pub fn parse_tool_scope_to_capability(raw: &str) -> Result<Capability, CoreError> {
    let scope = raw.trim();
    if is_forbidden_wildcard_scope(scope) {
        return Err(CoreError::WorkerCardInvalid {
            reason: format!("wildcard privilege escalation forbidden in tool_scope '{scope}'"),
        });
    }
    if let Some(model) = scope.strip_prefix("llm:") {
        return Capability::llm(model, WildcardPolicy::Deny).map_err(|e| {
            CoreError::WorkerCardInvalid {
                reason: e.to_string(),
            }
        });
    }
    if let Some(path) = scope.strip_prefix("fs.read:") {
        let p = ensure_leading_slash(path);
        return Capability::fs_read(p, WildcardPolicy::Deny).map_err(|e| {
            CoreError::WorkerCardInvalid {
                reason: e.to_string(),
            }
        });
    }
    if let Some(path) = scope.strip_prefix("fs.write:") {
        let p = ensure_leading_slash(path);
        return Capability::fs_write(p, WildcardPolicy::Deny).map_err(|e| {
            CoreError::WorkerCardInvalid {
                reason: e.to_string(),
            }
        });
    }
    if let Some(host) = scope.strip_prefix("net.egress:") {
        return Capability::net_egress(host, WildcardPolicy::Deny).map_err(|e| {
            CoreError::WorkerCardInvalid {
                reason: e.to_string(),
            }
        });
    }
    if let Some(ns) = scope.strip_prefix("state.read:") {
        return Capability::state_read(ns, WildcardPolicy::Deny).map_err(|e| {
            CoreError::WorkerCardInvalid {
                reason: e.to_string(),
            }
        });
    }
    if let Some(ns) = scope.strip_prefix("state.write:") {
        return Capability::state_write(ns, WildcardPolicy::Deny).map_err(|e| {
            CoreError::WorkerCardInvalid {
                reason: e.to_string(),
            }
        });
    }
    if let Some(mcp) = scope.strip_prefix("mcp:") {
        let (server, tool) = mcp
            .split_once('.')
            .ok_or_else(|| CoreError::WorkerCardInvalid {
                reason: format!("mcp scope '{scope}' must use format 'mcp:<server>.<tool>'"),
            })?;
        return Capability::mcp_tool(server, tool, WildcardPolicy::Deny).map_err(|e| {
            CoreError::WorkerCardInvalid {
                reason: e.to_string(),
            }
        });
    }
    Err(CoreError::WorkerCardInvalid {
        reason: format!("unrecognized tool_scope '{scope}'"),
    })
}

fn ensure_leading_slash(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    }
}

fn decode_hex_16(s: &str) -> Option<[u8; 16]> {
    let b = s.as_bytes();
    if b.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        let hi = (b[i * 2] as char).to_digit(16)?;
        let lo = (b[i * 2 + 1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

/// Deterministically compiles a [`WorkerCardManifest`] into ORBIT kernel primitives.
pub fn compile_worker_card(
    manifest: &WorkerCardManifest,
) -> Result<CompiledWorkerPolicy, CoreError> {
    validate_worker_card(manifest)?;
    let card_digest = compute_worker_card_digest(manifest);

    let mut caps_set: BTreeSet<Capability> = BTreeSet::new();

    // Always grant the exact pinned model LLM capability.
    caps_set.insert(
        Capability::llm(manifest.model_pin.trim(), WildcardPolicy::Deny).map_err(|e| {
            CoreError::WorkerCardInvalid {
                reason: e.to_string(),
            }
        })?,
    );

    // Lower workspace mounts into fs.read / fs.write capabilities.
    for mount in &manifest.workspace_mounts {
        for glob in &mount.path_globs {
            let normalized = ensure_leading_slash(glob.trim());
            caps_set.insert(
                Capability::fs_read(normalized.clone(), WildcardPolicy::Deny).map_err(|e| {
                    CoreError::WorkerCardInvalid {
                        reason: e.to_string(),
                    }
                })?,
            );
            if mount.access == MountAccess::ReadWrite {
                caps_set.insert(
                    Capability::fs_write(normalized, WildcardPolicy::Deny).map_err(|e| {
                        CoreError::WorkerCardInvalid {
                            reason: e.to_string(),
                        }
                    })?,
                );
            }
        }
    }

    // Lower memory namespace mounts into state.read / state.write capabilities.
    for mem in &manifest.memory_mounts {
        let ns = format!("{}.{}", mem.scope.trim(), mem.namespace_prefix.trim());
        caps_set.insert(
            Capability::state_read(ns.clone(), WildcardPolicy::Deny).map_err(|e| {
                CoreError::WorkerCardInvalid {
                    reason: e.to_string(),
                }
            })?,
        );
        if mem.access == MountAccess::ReadWrite {
            caps_set.insert(
                Capability::state_write(ns, WildcardPolicy::Deny).map_err(|e| {
                    CoreError::WorkerCardInvalid {
                        reason: e.to_string(),
                    }
                })?,
            );
        }
    }

    // Lower explicit tool scopes.
    for scope in &manifest.tool_scopes {
        caps_set.insert(parse_tool_scope_to_capability(scope)?);
    }

    // Lower pinned MCP tools.
    let mut action_risk_classes = manifest.action_risk_map.clone();
    for tool in &manifest.pinned_mcp_tools {
        let (server, tool_name) = match tool.tool_id.split_once('.') {
            Some((s, t)) => (s, t),
            None => ("pinned", tool.tool_id.as_str()),
        };
        caps_set.insert(
            Capability::mcp_tool(server, tool_name, WildcardPolicy::Deny).map_err(|e| {
                CoreError::WorkerCardInvalid {
                    reason: e.to_string(),
                }
            })?,
        );
        // CodeRabbit #13: Never allow action_risk_map to downgrade a pinned tool's declared risk.
        action_risk_classes
            .entry(tool.tool_id.clone())
            .and_modify(|existing| *existing = (*existing).max(tool.action_risk_class))
            .or_insert(tool.action_risk_class);
    }

    let mut max_allowed_trust_tier_by_risk = BTreeMap::new();
    for risk in ActionRiskClass::ALL {
        max_allowed_trust_tier_by_risk.insert(risk, risk.max_allowed_trust_tier());
    }

    Ok(CompiledWorkerPolicy {
        card_digest,
        capabilities: caps_set.into_iter().collect(),
        budget_cap_nano_usd: manifest.max_budget_nano_usd,
        max_steps: manifest.max_steps,
        sandbox_policy: manifest.sandbox_enforcement_policy,
        action_risk_classes,
        max_allowed_trust_tier_by_risk,
    })
}

/// Pure A2A-compatible discovery projection exposing zero internal secrets or tenant credentials.
#[must_use]
pub fn export_a2a_agent_card(
    card_id: &WorkerCardId,
    manifest: &WorkerCardManifest,
    card_digest: &ContentDigest,
    base_url: &str,
) -> Value {
    let clean_base = base_url.trim_end_matches('/');
    let mut skills: Vec<Value> = manifest
        .pinned_mcp_tools
        .iter()
        .map(|t| {
            json!({
                "id": t.tool_id,
                "name": t.tool_id,
                "risk_class": t.action_risk_class,
                "schema_sha256": t.schema_sha256,
            })
        })
        .collect();
    if skills.is_empty() {
        skills.push(json!({
            "id": manifest.slug,
            "name": manifest.display_name,
            "harness_kind": manifest.harness_kind,
        }));
    }

    json!({
        "name": manifest.display_name,
        "description": format!("ORBIT compiled worker card '{}' ({})", manifest.slug, manifest.harness_kind),
        "url": format!("{clean_base}/v1/worker-cards/{card_id}"),
        "version": manifest.schema_version,
        "capabilities": {
            "streaming": true,
            "pushNotifications": false,
            "stateTransitionHistory": true,
            "sandboxEnforcementPolicy": manifest.sandbox_enforcement_policy,
            "scheduleEligible": manifest.schedule_eligible,
        },
        "skills": skills,
        "orbit_card_id": card_id,
        "orbit_card_digest": card_digest,
        "orbit_schema_version": WORKER_CARD_SCHEMA_VERSION,
        "orbit_model_pin": manifest.model_pin,
    })
}
