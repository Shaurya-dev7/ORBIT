//! Content-addressed local SHA-256 Artifact Store (`REQ-STA-004`).
//!
//! Stores blobs under `<data_dir>/artifacts/<2-char-prefix>/<digest>` using
//! atomic temp-file + `sync_all` + rename writes, read-time SHA-256 verification,
//! and startup orphaned temp-file cleanup.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

use async_trait::async_trait;
use orbit_core::{ContentDigest, CoreError, PayloadRef};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::error::StateError;

/// Metadata for an immutable content-addressed artifact blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactMeta {
    pub digest: ContentDigest,
    pub byte_len: u64,
    #[serde(with = "time::serde::rfc3339")]
    pub modified_at: OffsetDateTime,
}

/// Health diagnostic returned by [`ArtifactStore::health_check`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactHealth {
    pub healthy: bool,
    pub backend: String,
    pub detail: String,
}

/// Object-safe, content-addressed asynchronous artifact store trait.
///
/// Implementations store immutable SHA-256-addressed blobs and verify byte length
/// and digest on every read to prevent silent truncation or bit-flip corruption.
#[async_trait]
pub trait ArtifactStore: Send + Sync {
    /// Short backend identifier (`"local"`, `"s3"`, `"memory"`).
    fn backend_name(&self) -> &'static str;

    /// Computes SHA-256, persists bytes immutably and idempotently, and returns a `PayloadRef::Blob`.
    async fn put_bytes(&self, bytes: &[u8]) -> Result<PayloadRef, StateError>;

    /// Fetches bytes referenced by `payload_ref`, verifying byte length and SHA-256 digest.
    async fn get_bytes(&self, payload_ref: &PayloadRef) -> Result<Vec<u8>, StateError>;

    /// Returns `true` if a blob with `digest` exists in the store.
    async fn exists(&self, digest: &ContentDigest) -> Result<bool, StateError>;

    /// Deletes a blob if present, returning `Ok(false)` cleanly when absent.
    async fn delete(&self, digest: &ContentDigest) -> Result<bool, StateError>;

    /// Lists metadata for all persisted blobs in the store.
    async fn list_artifact_metadata(&self) -> Result<Vec<ArtifactMeta>, StateError>;

    /// Deletes an artifact by digest (alias for `delete`).
    async fn delete_artifact(&self, digest: &ContentDigest) -> Result<bool, StateError> {
        self.delete(digest).await
    }

    /// Probes store reachability and returns redacted health diagnostics.
    async fn health_check(&self) -> Result<ArtifactHealth, StateError>;

    /// Returns an optional short-lived presigned GET URL (`1 <= ttl_secs <= 3600`).
    ///
    /// Local filesystem stores return `Ok(None)`.
    async fn presign_get(
        &self,
        digest: &ContentDigest,
        ttl_secs: u64,
    ) -> Result<Option<String>, StateError>;
}

/// Local filesystem content-addressed artifact store.
#[derive(Debug, Clone)]
pub struct LocalArtifactStore {
    root_dir: PathBuf,
}

impl LocalArtifactStore {
    /// Creates a [`LocalArtifactStore`] rooted at `<data_dir>/artifacts`.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: data_dir.into().join("artifacts"),
        }
    }

    fn blob_path(&self, digest: &ContentDigest) -> PathBuf {
        let hex = digest.as_str();
        let prefix = &hex[..2];
        self.root_dir.join(prefix).join(hex)
    }

    /// Removes stale `.tmp-*` / `*.tmp` files left behind by interrupted writes.
    pub fn cleanup_orphaned_temps(&self) -> Result<usize, StateError> {
        if !self.root_dir.exists() {
            return Ok(0);
        }
        let mut removed = 0usize;
        for entry in fs::read_dir(&self.root_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                for sub in fs::read_dir(&path)? {
                    let sub = sub?;
                    let sub_path = sub.path();
                    if sub_path.is_file() && is_temp_artifact_file(&sub_path) {
                        fs::remove_file(&sub_path)?;
                        removed += 1;
                    }
                }
            } else if path.is_file() && is_temp_artifact_file(&path) {
                fs::remove_file(&path)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Verifies that the artifact root directory can be created and accessed.
    pub fn health_check(&self) -> Result<(), StateError> {
        fs::create_dir_all(&self.root_dir)?;
        let probe = self
            .root_dir
            .join(format!(".health-{}.tmp", Uuid::new_v4()));
        {
            let mut f = File::create(&probe)?;
            f.write_all(b"ok")?;
            f.sync_all()?;
        }
        fs::remove_file(&probe)?;
        Ok(())
    }

    /// Computes SHA-256 of `bytes` and persists atomically via temp file + `sync_all` + rename.
    ///
    /// If an artifact with the same digest already exists on disk, verifies its integrity
    /// rather than blindly assuming it is intact.
    pub fn put_bytes(&self, bytes: &[u8]) -> Result<(ContentDigest, u64), StateError> {
        let hash = Sha256::digest(bytes);
        let digest = ContentDigest::new(hex::encode(hash))?;
        let final_path = self.blob_path(&digest);

        if final_path.exists() {
            let existing = fs::read(&final_path)?;
            let existing_hex = hex::encode(Sha256::digest(&existing));
            if existing_hex != digest.as_str() {
                return Err(CoreError::CheckpointCorrupt {
                    reason: format!(
                        "existing artifact {} on disk failed integrity check (actual {})",
                        digest.as_str(),
                        existing_hex
                    ),
                }
                .into());
            }
            return Ok((digest, bytes.len() as u64));
        }

        let parent = final_path
            .parent()
            .expect("blob_path always has shard parent dir");
        fs::create_dir_all(parent)?;

        let tmp_name = format!(".tmp-{}-{}.tmp", digest.as_str(), Uuid::new_v4());
        let tmp_path = parent.join(tmp_name);

        {
            let mut file = File::create(&tmp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }

        if let Err(err) = fs::rename(&tmp_path, &final_path) {
            if !final_path.exists() {
                let _ = fs::remove_file(&tmp_path);
                return Err(err.into());
            }
            let _ = fs::remove_file(&tmp_path);
        }

        Ok((digest, bytes.len() as u64))
    }

    /// Reads artifact bytes and verifies the SHA-256 digest on disk.
    ///
    /// Distinguishes empty/truncated files from bit-flipped corruption; both return
    /// [`CoreError::CheckpointCorrupt`].
    pub fn get_bytes(&self, digest: &ContentDigest) -> Result<Vec<u8>, StateError> {
        let path = self.blob_path(digest);
        if !path.exists() {
            return Err(StateError::NotFound(format!(
                "artifact {} not found",
                digest.as_str()
            )));
        }

        let bytes = fs::read(&path)?;
        if bytes.is_empty() && digest.as_str() != sha256_empty_hex() {
            return Err(CoreError::CheckpointCorrupt {
                reason: format!(
                    "artifact {} on disk is zero-byte/truncated",
                    digest.as_str()
                ),
            }
            .into());
        }

        let actual_hex = hex::encode(Sha256::digest(&bytes));
        if actual_hex != digest.as_str() {
            return Err(CoreError::CheckpointCorrupt {
                reason: format!(
                    "artifact digest mismatch on disk (corrupt or truncated): expected {}, actual {}",
                    digest.as_str(),
                    actual_hex
                ),
            }
            .into());
        }

        Ok(bytes)
    }
}

#[async_trait]
impl ArtifactStore for LocalArtifactStore {
    fn backend_name(&self) -> &'static str {
        "local"
    }

    async fn put_bytes(&self, bytes: &[u8]) -> Result<PayloadRef, StateError> {
        let store = self.clone();
        let data = bytes.to_vec();
        let (digest, byte_len) = tokio::task::spawn_blocking(move || store.put_bytes(&data))
            .await
            .map_err(|e| StateError::InvalidState(format!("artifact put task failed: {e}")))??;
        Ok(PayloadRef::Blob {
            digest,
            media_type: "application/octet-stream".to_string(),
            byte_len,
        })
    }

    async fn get_bytes(&self, payload_ref: &PayloadRef) -> Result<Vec<u8>, StateError> {
        match payload_ref {
            PayloadRef::Inline { body, .. } => Ok(body.as_bytes().to_vec()),
            PayloadRef::Blob {
                digest, byte_len, ..
            } => {
                let store = self.clone();
                let d = digest.clone();
                let expected_len = *byte_len;
                let bytes = tokio::task::spawn_blocking(move || store.get_bytes(&d))
                    .await
                    .map_err(|e| {
                        StateError::InvalidState(format!("artifact get task failed: {e}"))
                    })??;
                if expected_len > 0 && bytes.len() as u64 != expected_len {
                    return Err(CoreError::CheckpointCorrupt {
                        reason: format!(
                            "artifact {} size mismatch (truncated or altered): expected {} bytes, got {}",
                            digest.as_str(),
                            expected_len,
                            bytes.len()
                        ),
                    }
                    .into());
                }
                Ok(bytes)
            }
        }
    }

    async fn exists(&self, digest: &ContentDigest) -> Result<bool, StateError> {
        let path = self.blob_path(digest);
        tokio::task::spawn_blocking(move || path.exists())
            .await
            .map_err(|e| {
                StateError::Core(CoreError::TransientStore {
                    reason: format!("artifact exists task failed: {e}"),
                })
            })
    }

    async fn delete(&self, digest: &ContentDigest) -> Result<bool, StateError> {
        let path = self.blob_path(digest);
        tokio::task::spawn_blocking(move || -> Result<bool, StateError> {
            if !path.exists() {
                return Ok(false);
            }
            fs::remove_file(&path)?;
            Ok(true)
        })
        .await
        .map_err(|e| {
            StateError::Core(CoreError::TransientStore {
                reason: format!("artifact delete task failed: {e}"),
            })
        })?
    }

    async fn list_artifact_metadata(&self) -> Result<Vec<ArtifactMeta>, StateError> {
        let root_dir = self.root_dir.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<ArtifactMeta>, StateError> {
            if !root_dir.exists() {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            for entry in fs::read_dir(&root_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                for sub in fs::read_dir(&path)? {
                    let sub = sub?;
                    let sub_path = sub.path();
                    if !sub_path.is_file() || is_temp_artifact_file(&sub_path) {
                        continue;
                    }
                    let Some(name) = sub_path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    let Ok(digest) = ContentDigest::new(name.to_string()) else {
                        continue;
                    };
                    let meta = fs::metadata(&sub_path)?;
                    let modified_at = meta
                        .modified()
                        .ok()
                        .map(OffsetDateTime::from)
                        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
                    out.push(ArtifactMeta {
                        digest,
                        byte_len: meta.len(),
                        modified_at,
                    });
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| StateError::InvalidState(format!("artifact list task failed: {e}")))?
    }

    async fn health_check(&self) -> Result<ArtifactHealth, StateError> {
        let store = self.clone();
        let res = tokio::task::spawn_blocking(move || store.health_check())
            .await
            .map_err(|e| StateError::InvalidState(format!("artifact health task failed: {e}")))?;
        match res {
            Ok(()) => Ok(ArtifactHealth {
                healthy: true,
                backend: "local".to_string(),
                detail: "local filesystem artifact store writable".to_string(),
            }),
            Err(err) => Ok(ArtifactHealth {
                healthy: false,
                backend: "local".to_string(),
                detail: err.to_string(),
            }),
        }
    }

    async fn presign_get(
        &self,
        _digest: &ContentDigest,
        ttl_secs: u64,
    ) -> Result<Option<String>, StateError> {
        if !(1..=3600).contains(&ttl_secs) {
            return Err(StateError::InvalidState(format!(
                "presign_get ttl_secs must be in 1..=3600, got {ttl_secs}"
            )));
        }
        Ok(None)
    }
}

fn is_temp_artifact_file(path: &std::path::Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.starts_with(".tmp-") || name.ends_with(".tmp")
}

fn sha256_empty_hex() -> &'static str {
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
}
