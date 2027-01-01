//! Pure STORM-style workspace coordination domain types and validation (`orbit-core`, zero I/O).
//!
//! Tracks versioned workspace files, read-dependency sets, optimistic patch commits,
//! exclusive reservation leases, path canonicalization, and OS sandbox enforcement checks.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::ids::{AttemptEpoch, ContentDigest, TaskId};

/// Default TTL in seconds for exclusive workspace file reservation leases.
pub const DEFAULT_WORKSPACE_RESERVATION_TTL_SECS: u64 = 15;

/// Identifier of a coordinated workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceId(Uuid);

impl WorkspaceId {
    /// Wraps an existing [`Uuid`] without performing any I/O or randomness.
    #[must_use]
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// Returns the underlying [`Uuid`].
    #[must_use]
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<Uuid> for WorkspaceId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

/// Enforcement policy controlling whether OS-level sandbox isolation is mandatory.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceEnforcementPolicy {
    #[default]
    StrictOsEnforced,
    AllowDevFallback,
}

impl WorkspaceEnforcementPolicy {
    /// Canonical lowercase wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StrictOsEnforced => "strict_os_enforced",
            Self::AllowDevFallback => "allow_dev_fallback",
        }
    }

    /// Parses canonical wire strings strictly.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "strict_os_enforced" => Ok(Self::StrictOsEnforced),
            "allow_dev_fallback" => Ok(Self::AllowDevFallback),
            _ => Err(CoreError::InvalidIdentifier {
                reason: format!("unknown workspace enforcement policy '{raw}'"),
            }),
        }
    }
}

impl fmt::Display for WorkspaceEnforcementPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Reported sandbox enforcement tier backing workspace isolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxEnforcementTier {
    OsEnforcedOci,
    OsEnforcedLandlock,
    OsEnforcedSeatbelt,
    UnenforcedDev,
}

impl SandboxEnforcementTier {
    /// Canonical lowercase wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OsEnforcedOci => "os_enforced_oci",
            Self::OsEnforcedLandlock => "os_enforced_landlock",
            Self::OsEnforcedSeatbelt => "os_enforced_seatbelt",
            Self::UnenforcedDev => "unenforced_dev",
        }
    }

    /// Parses canonical wire strings strictly.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "os_enforced_oci" => Ok(Self::OsEnforcedOci),
            "os_enforced_landlock" => Ok(Self::OsEnforcedLandlock),
            "os_enforced_seatbelt" => Ok(Self::OsEnforcedSeatbelt),
            "unenforced_dev" => Ok(Self::UnenforcedDev),
            _ => Err(CoreError::InvalidIdentifier {
                reason: format!("unknown sandbox enforcement tier '{raw}'"),
            }),
        }
    }

    /// Returns `true` iff this tier provides kernel/OS-enforced filesystem isolation.
    #[must_use]
    pub const fn is_os_enforced(self) -> bool {
        matches!(
            self,
            Self::OsEnforcedOci | Self::OsEnforcedLandlock | Self::OsEnforcedSeatbelt
        )
    }
}

impl fmt::Display for SandboxEnforcementTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Authoritative version metadata for a file tracked inside a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileVersion {
    pub rel_path: String,
    pub file_version: u64,
    pub content_sha256: ContentDigest,
    pub byte_len: u64,
    pub updated_by_task_id: Option<TaskId>,
    pub updated_by_epoch: Option<AttemptEpoch>,
}

/// Read-set observation captured by a task before proposing a workspace commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceReadEntry {
    pub rel_path: String,
    pub observed_version: u64,
    pub observed_sha256: Option<ContentDigest>,
}

/// Single file mutation operation in an atomic workspace patch commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkspacePatchOp {
    Upsert {
        rel_path: String,
        content_sha256: ContentDigest,
        byte_len: u64,
        content_base64: Option<String>,
    },
    Delete {
        rel_path: String,
    },
}

impl WorkspacePatchOp {
    /// Returns the workspace-relative path targeted by this operation.
    #[must_use]
    pub fn rel_path(&self) -> &str {
        match self {
            Self::Upsert { rel_path, .. } | Self::Delete { rel_path } => rel_path,
        }
    }
}

/// Classification of a STORM workspace commit conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    StaleReadDependency,
    TargetModified,
    LeaseHeldByOther,
}

/// Structured conflict detail returned when [`validate_storm_commit`] rejects a patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceConflictDetail {
    pub rel_path: String,
    pub expected_version: u64,
    pub current_version: u64,
    pub kind: ConflictKind,
    pub holder_task_id: Option<TaskId>,
}

/// Builds the canonical resource lease key for a file within a workspace.
#[must_use]
pub fn workspace_lease_resource_key(workspace_id: &WorkspaceId, rel_path: &str) -> String {
    format!("workspace:{workspace_id}:{rel_path}")
}

/// Strictly validates and normalizes a workspace-relative POSIX file path.
///
/// Rejects empty paths, NUL bytes, control characters, backslashes, leading or trailing `/`,
/// empty segments (`//`), Windows drive prefixes (e.g. `C:` or `C:/foo`), `.` / `..` traversal
/// segments, and any `.git` metadata segment.
pub fn normalize_workspace_rel_path(path: &str) -> Result<String, CoreError> {
    if path.is_empty() {
        return Err(CoreError::WorkspacePathInvalid {
            path: path.to_string(),
            reason: "path must not be empty".to_string(),
        });
    }
    if path.contains('\0') || path.chars().any(char::is_control) {
        return Err(CoreError::WorkspacePathInvalid {
            path: path.to_string(),
            reason: "path contains null or control characters".to_string(),
        });
    }
    if path.contains('\\') {
        return Err(CoreError::WorkspacePathInvalid {
            path: path.to_string(),
            reason: "backslashes are not permitted in workspace paths".to_string(),
        });
    }
    if path.starts_with('/') {
        return Err(CoreError::WorkspacePathInvalid {
            path: path.to_string(),
            reason: "absolute paths are not permitted".to_string(),
        });
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(CoreError::WorkspacePathInvalid {
            path: path.to_string(),
            reason: "Windows drive prefixes are not permitted".to_string(),
        });
    }
    if path.ends_with('/') {
        return Err(CoreError::WorkspacePathInvalid {
            path: path.to_string(),
            reason: "trailing slash is not permitted".to_string(),
        });
    }

    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(CoreError::WorkspacePathInvalid {
                path: path.to_string(),
                reason: "empty path segment is not permitted".to_string(),
            });
        }
        if segment == "." || segment == ".." {
            return Err(CoreError::WorkspacePathInvalid {
                path: path.to_string(),
                reason: format!("traversal segment '{segment}' is not permitted"),
            });
        }
        if segment.eq_ignore_ascii_case(".git") {
            return Err(CoreError::WorkspacePathInvalid {
                path: path.to_string(),
                reason: "writes to .git metadata are not permitted".to_string(),
            });
        }
    }

    Ok(path.to_string())
}

/// Fails closed when strict OS enforcement is required and the sandbox tier is unenforced.
pub fn check_enforcement_tier(
    policy: WorkspaceEnforcementPolicy,
    tier: SandboxEnforcementTier,
) -> Result<(), CoreError> {
    if policy == WorkspaceEnforcementPolicy::StrictOsEnforced && !tier.is_os_enforced() {
        return Err(CoreError::WorkspaceEnforcementRequired {
            reason: format!(
                "policy '{}' requires an OS-enforced sandbox tier, got '{}'",
                policy.as_str(),
                tier.as_str()
            ),
        });
    }
    Ok(())
}

/// Validates a STORM-style optimistic workspace commit against read dependencies,
/// target file versions, and active file reservation leases.
///
/// Rules:
/// 1. Every entry in `read_set` must match its current authoritative `file_version`
///    (defaulting to `0` when absent). Mismatches produce `TargetModified` if the path
///    is also targeted by `target_ops`, or `StaleReadDependency` otherwise.
/// 2. Every target path in `target_ops` must not be leased by another `(task_id, attempt_epoch)`.
///    If held by a different owner, produces `LeaseHeldByOther`.
/// 3. Blind overwrites/deletes of existing files (`current_version > 0`) that are absent
///    from `read_set` are rejected with `TargetModified { expected_version: 0, current_version }`.
///    Creating a brand-new file (`current_version == 0`) without a prior read is allowed.
pub fn validate_storm_commit(
    read_set: &[WorkspaceReadEntry],
    target_ops: &[WorkspacePatchOp],
    current_versions: &BTreeMap<String, WorkspaceFileVersion>,
    active_reservation_holders: &BTreeMap<String, (TaskId, AttemptEpoch)>,
    task_id: &TaskId,
    attempt_epoch: AttemptEpoch,
) -> Result<(), Vec<WorkspaceConflictDetail>> {
    let target_paths: BTreeSet<&str> = target_ops.iter().map(WorkspacePatchOp::rel_path).collect();
    let mut read_versions: BTreeMap<&str, u64> = BTreeMap::new();
    let mut conflicts = Vec::new();

    for entry in read_set {
        read_versions
            .entry(entry.rel_path.as_str())
            .or_insert(entry.observed_version);
        let current_ver = current_versions
            .get(&entry.rel_path)
            .map(|f| f.file_version)
            .unwrap_or(0);
        if current_ver != entry.observed_version {
            let kind = if target_paths.contains(entry.rel_path.as_str()) {
                ConflictKind::TargetModified
            } else {
                ConflictKind::StaleReadDependency
            };
            conflicts.push(WorkspaceConflictDetail {
                rel_path: entry.rel_path.clone(),
                expected_version: entry.observed_version,
                current_version: current_ver,
                kind,
                holder_task_id: None,
            });
        }
    }

    for op in target_ops {
        let path = op.rel_path();
        let current_ver = current_versions
            .get(path)
            .map(|f| f.file_version)
            .unwrap_or(0);

        if let Some((holder_task, holder_epoch)) = active_reservation_holders.get(path) {
            if (*holder_task, *holder_epoch) != (*task_id, attempt_epoch) {
                conflicts.push(WorkspaceConflictDetail {
                    rel_path: path.to_string(),
                    expected_version: read_versions.get(path).copied().unwrap_or(0),
                    current_version: current_ver,
                    kind: ConflictKind::LeaseHeldByOther,
                    holder_task_id: Some(*holder_task),
                });
            }
        }

        if !read_versions.contains_key(path) && current_ver > 0 {
            conflicts.push(WorkspaceConflictDetail {
                rel_path: path.to_string(),
                expected_version: 0,
                current_version: current_ver,
                kind: ConflictKind::TargetModified,
                holder_task_id: None,
            });
        }
    }

    if conflicts.is_empty() {
        Ok(())
    } else {
        conflicts.sort_by(|a, b| {
            a.rel_path
                .cmp(&b.rel_path)
                .then_with(|| a.kind.cmp(&b.kind))
                .then_with(|| a.expected_version.cmp(&b.expected_version))
                .then_with(|| a.current_version.cmp(&b.current_version))
                .then_with(|| a.holder_task_id.cmp(&b.holder_task_id))
        });
        conflicts.dedup();
        Err(conflicts)
    }
}
