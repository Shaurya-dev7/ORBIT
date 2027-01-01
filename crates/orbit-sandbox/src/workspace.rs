//! Workspace staging, canonical tamper verification, and scratch-to-patch extraction.
//!
//! Provides a fail-closed staging session that snapshots a canonical workspace directory into
//! a separate scratch directory so tools can mutate scratch freely while the kernel keeps an
//! immutable SHA-256 baseline manifest of canonical files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use orbit_core::{
    check_enforcement_tier, normalize_workspace_rel_path, sha256_hex, ContentDigest, CoreError,
    SandboxEnforcementTier, WorkspaceEnforcementPolicy, WorkspaceId, WorkspacePatchOp,
};

use crate::{OciMount, SandboxError};

/// Deterministic SHA-256 manifest of all non-`.git` files under a workspace root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceManifest {
    files: BTreeMap<String, (ContentDigest, u64)>,
}

impl WorkspaceManifest {
    /// Recursively walks `root`, skipping `.git/` directories, normalizing relative paths via
    /// [`normalize_workspace_rel_path`], and hashing each file with [`sha256_hex`].
    pub fn capture(root: &Path) -> Result<Self, SandboxError> {
        let mut files = BTreeMap::new();
        walk_and_hash(root, "", &mut files)?;
        Ok(Self { files })
    }

    /// Returns the sorted map of normalized `rel_path -> (content_sha256, byte_len)`.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, (ContentDigest, u64)> {
        &self.files
    }

    /// Number of tracked files in this manifest.
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Returns `true` when the manifest contains no files.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Looks up `(content_sha256, byte_len)` for a normalized relative path.
    #[must_use]
    pub fn get(&self, rel_path: &str) -> Option<&(ContentDigest, u64)> {
        self.files.get(rel_path)
    }

    /// Computes a deterministic SHA-256 tree digest over sorted `"<rel_path>:<sha256>\n"` lines.
    pub fn tree_sha256(&self) -> Result<ContentDigest, SandboxError> {
        let mut acc = String::new();
        for (rel_path, (digest, _)) in &self.files {
            acc.push_str(rel_path);
            acc.push(':');
            acc.push_str(digest.as_str());
            acc.push('\n');
        }
        Ok(ContentDigest::new(sha256_hex(acc.as_bytes()))?)
    }

    /// Re-captures `root` and verifies that the exact file set, SHA-256 digests, and byte
    /// lengths match this manifest. Any divergence returns [`CoreError::WorkspaceBypassDetected`].
    pub fn verify_unchanged(
        &self,
        root: &Path,
        workspace_id: &WorkspaceId,
    ) -> Result<(), SandboxError> {
        let current = match Self::capture(root) {
            Ok(m) => m,
            Err(SandboxError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(bypass_error(
                    workspace_id,
                    format!(
                        "workspace root '{}' is missing or inaccessible",
                        root.display()
                    ),
                ));
            }
            Err(SandboxError::Core(CoreError::WorkspacePathInvalid { path, reason })) => {
                return Err(bypass_error(
                    workspace_id,
                    format!("invalid entry '{path}' detected in canonical root: {reason}"),
                ));
            }
            Err(e) => return Err(e),
        };

        let mut diffs = Vec::new();
        let all_paths: BTreeSet<&str> = self
            .files
            .keys()
            .chain(current.files.keys())
            .map(String::as_str)
            .collect();

        for path in all_paths {
            match (self.files.get(path), current.files.get(path)) {
                (Some((exp_sha, exp_len)), Some((cur_sha, cur_len))) => {
                    if exp_sha != cur_sha || exp_len != cur_len {
                        diffs.push(format!(
                            "modified '{path}' (expected {exp_sha}/{exp_len}B, got {cur_sha}/{cur_len}B)"
                        ));
                    }
                }
                (Some(_), None) => diffs.push(format!("deleted '{path}'")),
                (None, Some(_)) => diffs.push(format!("unexpected file '{path}'")),
                (None, None) => {}
            }
        }

        if diffs.is_empty() {
            Ok(())
        } else {
            Err(bypass_error(workspace_id, diffs.join("; ")))
        }
    }
}

/// Deterministic patch extracted from comparing a session's scratch directory against its base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchPatchResult {
    pub ops: Vec<WorkspacePatchOp>,
    pub unified_diff: String,
    pub base_tree_sha: ContentDigest,
    pub post_tree_sha: ContentDigest,
}

/// Staged workspace isolation session backed by a canonical baseline and mutable scratch copy.
///
/// Does NOT delete `canonical_root` or `scratch_root` on `Drop`; callers own directory lifecycle.
#[derive(Debug, Clone)]
pub struct WorkspaceSandboxSession {
    workspace_id: WorkspaceId,
    canonical_root: PathBuf,
    scratch_root: PathBuf,
    policy: WorkspaceEnforcementPolicy,
    tier: SandboxEnforcementTier,
    base_manifest: WorkspaceManifest,
}

impl WorkspaceSandboxSession {
    /// Detects the highest honest OS-enforced sandbox tier available on this host.
    ///
    /// Returns [`SandboxEnforcementTier::OsEnforcedOci`] only when `prefer_oci` is `true` and an
    /// OCI runtime CLI (`docker` or `podman`) is present on `PATH`. Otherwise returns
    /// [`SandboxEnforcementTier::UnenforcedDev`] so [`WorkspaceEnforcementPolicy::StrictOsEnforced`]
    /// fails closed rather than claiming Landlock/Seatbelt enforcement that is not actively applied.
    #[must_use]
    pub fn detect_enforcement_tier(prefer_oci: bool) -> SandboxEnforcementTier {
        if prefer_oci && (crate::which_exists("docker") || crate::which_exists("podman")) {
            SandboxEnforcementTier::OsEnforcedOci
        } else {
            SandboxEnforcementTier::UnenforcedDev
        }
    }

    /// Opens a staged workspace session.
    ///
    /// Checks [`check_enforcement_tier`] FIRST so `StrictOsEnforced` + `UnenforcedDev` fails closed
    /// before touching the filesystem or creating `scratch_root`.
    pub fn open(
        workspace_id: WorkspaceId,
        canonical_root: PathBuf,
        scratch_root: PathBuf,
        policy: WorkspaceEnforcementPolicy,
        tier: SandboxEnforcementTier,
    ) -> Result<Self, SandboxError> {
        check_enforcement_tier(policy, tier)?;

        let canon_resolved = fs::canonicalize(&canonical_root)?;
        if let Ok(scratch_resolved) = fs::canonicalize(&scratch_root) {
            if scratch_resolved == canon_resolved || scratch_resolved.starts_with(&canon_resolved) {
                return Err(CoreError::WorkspacePathInvalid {
                    path: scratch_root.to_string_lossy().into_owned(),
                    reason: "scratch_root must not be equal to or inside canonical_root"
                        .to_string(),
                }
                .into());
            }
        } else if scratch_root == canonical_root || scratch_root.starts_with(&canonical_root) {
            return Err(CoreError::WorkspacePathInvalid {
                path: scratch_root.to_string_lossy().into_owned(),
                reason: "scratch_root must not be equal to or inside canonical_root".to_string(),
            }
            .into());
        }

        let base_manifest = WorkspaceManifest::capture(&canonical_root)?;

        fs::create_dir_all(&scratch_root)?;
        for rel_path in base_manifest.files().keys() {
            let src = join_rel_path(&canonical_root, rel_path);
            let dst = join_rel_path(&scratch_root, rel_path);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&src, &dst)?;
        }

        Ok(Self {
            workspace_id,
            canonical_root,
            scratch_root,
            policy,
            tier,
            base_manifest,
        })
    }

    /// Detects the available enforcement tier via [`Self::detect_enforcement_tier`] and opens
    /// the staged session.
    pub fn open_with_auto_tier(
        workspace_id: WorkspaceId,
        canonical_root: PathBuf,
        scratch_root: PathBuf,
        policy: WorkspaceEnforcementPolicy,
        prefer_oci: bool,
    ) -> Result<Self, SandboxError> {
        let tier = Self::detect_enforcement_tier(prefer_oci);
        Self::open(workspace_id, canonical_root, scratch_root, policy, tier)
    }

    /// Materializes a read-only base directory from content-addressed snapshot blobs (matching a
    /// commit/receipt's `base_tree_sha`) and opens an isolated writable scratch layer on top.
    ///
    /// Returns `(session, base_tree_sha)` so `RecordedReplay` and `HybridFork` verify the exact
    /// base snapshot without ever mutating the live canonical workspace.
    pub fn from_base_snapshot(
        snapshot_files: &BTreeMap<String, Vec<u8>>,
        scratch_root: PathBuf,
        policy: WorkspaceEnforcementPolicy,
        prefer_oci: bool,
    ) -> Result<(Self, ContentDigest), SandboxError> {
        let tier = Self::detect_enforcement_tier(prefer_oci);
        check_enforcement_tier(policy, tier)?;

        let base_root = scratch_root.with_file_name(format!(
            "{}-base",
            scratch_root
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("orbit-cow")
        ));
        fs::create_dir_all(&base_root)?;
        fs::create_dir_all(&scratch_root)?;

        for (raw_path, bytes) in snapshot_files {
            let rel_path = normalize_workspace_rel_path(raw_path)?;
            let base_dst = join_rel_path(&base_root, &rel_path);
            if let Some(parent) = base_dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&base_dst, bytes)?;

            let scratch_dst = join_rel_path(&scratch_root, &rel_path);
            if let Some(parent) = scratch_dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&scratch_dst, bytes)?;
        }

        let base_manifest = WorkspaceManifest::capture(&base_root)?;
        let base_tree_sha = base_manifest.tree_sha256()?;
        let session = Self {
            workspace_id: WorkspaceId::from_uuid(uuid::Uuid::new_v4()),
            canonical_root: base_root,
            scratch_root,
            policy,
            tier,
            base_manifest,
        };
        Ok((session, base_tree_sha))
    }

    #[must_use]
    pub fn workspace_id(&self) -> &WorkspaceId {
        &self.workspace_id
    }

    #[must_use]
    pub fn canonical_root(&self) -> &Path {
        &self.canonical_root
    }

    #[must_use]
    pub fn scratch_root(&self) -> &Path {
        &self.scratch_root
    }

    #[must_use]
    pub fn policy(&self) -> WorkspaceEnforcementPolicy {
        self.policy
    }

    #[must_use]
    pub fn tier(&self) -> SandboxEnforcementTier {
        self.tier
    }

    #[must_use]
    pub fn base_manifest(&self) -> &WorkspaceManifest {
        &self.base_manifest
    }

    /// Builds OCI bind mounts exposing the canonical root read-only at `/workspace-canonical`
    /// and the mutable scratch root read-write at `/workspace`.
    #[must_use]
    pub fn build_oci_mounts(&self) -> Vec<OciMount> {
        vec![
            OciMount {
                host_path: self.canonical_root.to_string_lossy().into_owned(),
                container_path: "/workspace-canonical".to_string(),
                read_only: true,
            },
            OciMount {
                host_path: self.scratch_root.to_string_lossy().into_owned(),
                container_path: "/workspace".to_string(),
                read_only: false,
            },
        ]
    }

    /// Verifies that no file in `canonical_root` was modified, deleted, or created out-of-band.
    pub fn verify_canonical_intact(&self) -> Result<(), SandboxError> {
        self.base_manifest
            .verify_unchanged(&self.canonical_root, &self.workspace_id)
    }

    /// Compares `scratch_root` against `base_manifest` (skipping `.git/`) and emits sorted
    /// patch operations, a readable unified diff, and deterministic base/post tree SHA-256 digests.
    pub fn extract_scratch_patch(&self) -> Result<ScratchPatchResult, SandboxError> {
        let scratch_manifest = WorkspaceManifest::capture(&self.scratch_root)?;
        let base_tree_sha = self.base_manifest.tree_sha256()?;
        let post_tree_sha = scratch_manifest.tree_sha256()?;

        let mut ops = Vec::new();
        let mut unified_diff = String::new();

        let all_paths: BTreeSet<&str> = self
            .base_manifest
            .files()
            .keys()
            .chain(scratch_manifest.files().keys())
            .map(String::as_str)
            .collect();

        for rel_path in all_paths {
            match (
                self.base_manifest.get(rel_path),
                scratch_manifest.get(rel_path),
            ) {
                (None, Some((new_sha, new_len))) => {
                    let new_bytes = fs::read(join_rel_path(&self.scratch_root, rel_path))?;
                    ops.push(WorkspacePatchOp::Upsert {
                        rel_path: rel_path.to_string(),
                        content_sha256: new_sha.clone(),
                        byte_len: *new_len,
                        content_base64: Some(encode_base64(&new_bytes)),
                    });
                    append_unified_diff(&mut unified_diff, rel_path, None, Some(&new_bytes));
                }
                (Some((old_sha, old_len)), Some((new_sha, new_len)))
                    if old_sha != new_sha || old_len != new_len =>
                {
                    let old_bytes = fs::read(join_rel_path(&self.canonical_root, rel_path)).ok();
                    let new_bytes = fs::read(join_rel_path(&self.scratch_root, rel_path))?;
                    ops.push(WorkspacePatchOp::Upsert {
                        rel_path: rel_path.to_string(),
                        content_sha256: new_sha.clone(),
                        byte_len: *new_len,
                        content_base64: Some(encode_base64(&new_bytes)),
                    });
                    append_unified_diff(
                        &mut unified_diff,
                        rel_path,
                        old_bytes.as_deref(),
                        Some(&new_bytes),
                    );
                }
                (Some(_), None) => {
                    let old_bytes = fs::read(join_rel_path(&self.canonical_root, rel_path)).ok();
                    ops.push(WorkspacePatchOp::Delete {
                        rel_path: rel_path.to_string(),
                    });
                    append_unified_diff(&mut unified_diff, rel_path, old_bytes.as_deref(), None);
                }
                (Some(_), Some(_)) | (None, None) => {}
            }
        }

        Ok(ScratchPatchResult {
            ops,
            unified_diff,
            base_tree_sha,
            post_tree_sha,
        })
    }
}

fn bypass_error(workspace_id: &WorkspaceId, reason: String) -> SandboxError {
    SandboxError::Core(CoreError::WorkspaceBypassDetected {
        workspace_id: workspace_id.to_string(),
        reason,
    })
}

fn walk_and_hash(
    dir: &Path,
    prefix: &str,
    out: &mut BTreeMap<String, (ContentDigest, u64)>,
) -> Result<(), SandboxError> {
    let entries = fs::read_dir(dir)?;
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name =
            entry
                .file_name()
                .into_string()
                .map_err(|os| CoreError::WorkspacePathInvalid {
                    path: os.to_string_lossy().into_owned(),
                    reason: "non-UTF-8 path entry is not permitted".to_string(),
                })?;

        if file_type.is_dir() && name.eq_ignore_ascii_case(".git") {
            continue;
        }

        let joined = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };

        if file_type.is_symlink() {
            return Err(CoreError::WorkspacePathInvalid {
                path: joined,
                reason: "symlinks are not permitted in coordinated workspaces".to_string(),
            }
            .into());
        } else if file_type.is_dir() {
            walk_and_hash(&entry.path(), &joined, out)?;
        } else if file_type.is_file() {
            let rel_path = normalize_workspace_rel_path(&joined)?;
            let bytes = fs::read(entry.path())?;
            let digest = ContentDigest::new(sha256_hex(&bytes))?;
            out.insert(rel_path, (digest, bytes.len() as u64));
        }
    }
    Ok(())
}

fn join_rel_path(root: &Path, rel_path: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for seg in rel_path.split('/') {
        path.push(seg);
    }
    path
}

fn append_unified_diff(
    out: &mut String,
    rel_path: &str,
    old_bytes: Option<&[u8]>,
    new_bytes: Option<&[u8]>,
) {
    let old_label = if old_bytes.is_some() {
        format!("a/{rel_path}")
    } else {
        "/dev/null".to_string()
    };
    let new_label = if new_bytes.is_some() {
        format!("b/{rel_path}")
    } else {
        "/dev/null".to_string()
    };

    out.push_str(&format!("--- {old_label}\n+++ {new_label}\n"));

    let old_text = match old_bytes {
        Some(b) => match std::str::from_utf8(b) {
            Ok(s) => s,
            Err(_) => {
                out.push_str(&format!(
                    "Binary files {old_label} and {new_label} differ\n"
                ));
                return;
            }
        },
        None => "",
    };
    let new_text = match new_bytes {
        Some(b) => match std::str::from_utf8(b) {
            Ok(s) => s,
            Err(_) => {
                out.push_str(&format!(
                    "Binary files {old_label} and {new_label} differ\n"
                ));
                return;
            }
        },
        None => "",
    };

    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }

    let old_count = old_end - prefix;
    let new_count = new_end - prefix;
    let old_start = if old_count == 0 && prefix == 0 {
        0
    } else {
        prefix + 1
    };
    let new_start = if new_count == 0 && prefix == 0 {
        0
    } else {
        prefix + 1
    };

    out.push_str(&format!(
        "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
    ));
    for line in &old_lines[prefix..old_end] {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in &new_lines[prefix..new_end] {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
}

/// Minimal dependency-free RFC 4648 standard base64 encoder with `=` padding.
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
