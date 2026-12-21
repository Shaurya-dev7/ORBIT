//! S3-compatible content-addressed [`ArtifactStore`] backed by `object_store` (`Step 5.2`).
//!
//! Works with AWS S3, Cloudflare R2, MinIO, GCS S3-Interop, LocalStack, and
//! `object_store::memory::InMemory` (for `$0` unit & conformance tests).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::Method;
use object_store::aws::AmazonS3Builder;
use object_store::path::Path as ObjectPath;
use object_store::signer::Signer;
use object_store::{Error as ObjectStoreError, ObjectStore, ObjectStoreExt, PutPayload};
use orbit_core::{ContentDigest, CoreError, PayloadRef};
use sha2::{Digest, Sha256};

use crate::artifact::{ArtifactHealth, ArtifactMeta, ArtifactStore};
use crate::config::{redact_artifact_config, S3ArtifactConfig};
use crate::error::StateError;

/// Default multipart streaming upload threshold (`8 MiB`).
pub const DEFAULT_MULTIPART_THRESHOLD_BYTES: usize = 8 * 1024 * 1024;
/// Chunk size used for streaming multipart uploads (`64 KiB` minimum when testing small thresholds).
const MULTIPART_CHUNK_BYTES: usize = 5 * 1024 * 1024;

/// Content-addressed artifact store backed by any `object_store::ObjectStore` (S3, R2, MinIO, InMemory).
pub struct ObjectArtifactStore {
    store: Arc<dyn ObjectStore>,
    signer: Option<Arc<dyn Signer>>,
    prefix: String,
    multipart_threshold_bytes: usize,
    backend_label: &'static str,
    redacted_desc: String,
}

impl ObjectArtifactStore {
    /// Builds an [`ObjectArtifactStore`] from [`S3ArtifactConfig`] using `AmazonS3Builder`.
    pub fn from_s3_config(cfg: &S3ArtifactConfig) -> Result<Self, StateError> {
        if cfg.bucket.trim().is_empty() {
            return Err(StateError::InvalidState(
                "S3 artifact bucket must not be empty".to_string(),
            ));
        }
        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(&cfg.bucket)
            .with_region(&cfg.region)
            .with_allow_http(cfg.allow_http)
            .with_virtual_hosted_style_request(cfg.virtual_hosted_style);

        if let Some(ref endpoint) = cfg.endpoint {
            builder = builder.with_endpoint(endpoint);
        }
        if let Some(ref key_id) = cfg.access_key_id {
            builder = builder.with_access_key_id(key_id);
        }
        if let Some(ref secret) = cfg.secret_access_key {
            builder = builder.with_secret_access_key(secret);
        }

        let s3 = builder
            .build()
            .map_err(|e| StateError::InvalidState(format!("S3 artifact builder failed: {e}")))?;
        let s3_arc = Arc::new(s3);
        let store: Arc<dyn ObjectStore> = s3_arc.clone();
        let signer: Arc<dyn Signer> = s3_arc;

        Ok(Self {
            store,
            signer: Some(signer),
            prefix: cfg.prefix.trim_matches('/').to_string(),
            multipart_threshold_bytes: cfg.multipart_threshold_bytes.max(1024),
            backend_label: "s3",
            redacted_desc: redact_artifact_config(cfg),
        })
    }

    /// Constructs an [`ObjectArtifactStore`] over any `ObjectStore` (e.g., `InMemory`)
    /// so `$0` tests exercise the exact same production code path without cloud credentials.
    #[must_use]
    pub fn from_object_store(
        store: Arc<dyn ObjectStore>,
        prefix: impl Into<String>,
        multipart_threshold_bytes: usize,
    ) -> Self {
        let pfx = prefix.into().trim_matches('/').to_string();
        let desc = format!("memory://{pfx}");
        Self {
            store,
            signer: None,
            prefix: pfx,
            multipart_threshold_bytes: multipart_threshold_bytes.max(1024),
            backend_label: "memory",
            redacted_desc: desc,
        }
    }

    /// Computes the deterministic content-addressed object path:
    /// `<prefix>/sha256/<hex[0..2]>/<hex[2..4]>/<full_hex>`.
    #[must_use]
    pub fn object_path(&self, digest: &ContentDigest) -> ObjectPath {
        let h = digest.as_str();
        let path_str = if self.prefix.is_empty() {
            format!("sha256/{}/{}/{}", &h[..2], &h[2..4], h)
        } else {
            format!("{}/sha256/{}/{}/{}", self.prefix, &h[..2], &h[2..4], h)
        };
        ObjectPath::from(path_str)
    }

    /// Returns a redacted description safe for logging or `/v1/health`.
    #[must_use]
    pub fn redacted_description(&self) -> &str {
        &self.redacted_desc
    }
}

#[async_trait]
impl ArtifactStore for ObjectArtifactStore {
    fn backend_name(&self) -> &'static str {
        self.backend_label
    }

    async fn put_bytes(&self, bytes: &[u8]) -> Result<PayloadRef, StateError> {
        let digest = ContentDigest::new(hex::encode(Sha256::digest(bytes)))?;
        let path = self.object_path(&digest);
        let byte_len = bytes.len() as u64;

        // Idempotent pre-check: skip redundant upload if object already exists with matching size.
        match self.store.head(&path).await {
            Ok(meta) => {
                if meta.size != byte_len {
                    return Err(CoreError::CheckpointCorrupt {
                        reason: format!(
                            "existing object {} size mismatch: expected {} bytes, found {}",
                            digest.as_str(),
                            byte_len,
                            meta.size
                        ),
                    }
                    .into());
                }
                return Ok(PayloadRef::Blob {
                    digest,
                    media_type: "application/octet-stream".to_string(),
                    byte_len,
                });
            }
            Err(ObjectStoreError::NotFound { .. }) => {}
            Err(err) => {
                return Err(StateError::InvalidState(format!(
                    "object store head failed for {}: {err}",
                    digest.as_str()
                )));
            }
        }

        if bytes.len() < self.multipart_threshold_bytes {
            let payload = PutPayload::from(Bytes::copy_from_slice(bytes));
            self.store.put(&path, payload).await.map_err(|e| {
                StateError::InvalidState(format!(
                    "object store put failed for {}: {e}",
                    digest.as_str()
                ))
            })?;
        } else {
            let mut upload = self.store.put_multipart(&path).await.map_err(|e| {
                StateError::InvalidState(format!(
                    "object store put_multipart init failed for {}: {e}",
                    digest.as_str()
                ))
            })?;
            let chunk_size = self
                .multipart_threshold_bytes
                .clamp(1024, MULTIPART_CHUNK_BYTES);
            for chunk in bytes.chunks(chunk_size) {
                if let Err(e) = upload
                    .put_part(PutPayload::from(Bytes::copy_from_slice(chunk)))
                    .await
                {
                    let _ = upload.abort().await;
                    return Err(StateError::InvalidState(format!(
                        "object store multipart chunk failed for {}: {e}",
                        digest.as_str()
                    )));
                }
            }
            upload.complete().await.map_err(|e| {
                StateError::InvalidState(format!(
                    "object store multipart complete failed for {}: {e}",
                    digest.as_str()
                ))
            })?;
        }

        Ok(PayloadRef::Blob {
            digest,
            media_type: "application/octet-stream".to_string(),
            byte_len,
        })
    }

    async fn get_bytes(&self, payload_ref: &PayloadRef) -> Result<Vec<u8>, StateError> {
        let (digest, expected_len) = match payload_ref {
            PayloadRef::Inline { body, .. } => return Ok(body.as_bytes().to_vec()),
            PayloadRef::Blob {
                digest, byte_len, ..
            } => (digest, *byte_len),
        };
        let path = self.object_path(digest);
        let result = self.store.get(&path).await.map_err(|e| match e {
            ObjectStoreError::NotFound { .. } => {
                StateError::NotFound(format!("artifact {} not found", digest.as_str()))
            }
            other => StateError::InvalidState(format!(
                "object store get failed for {}: {other}",
                digest.as_str()
            )),
        })?;
        let data = result.bytes().await.map_err(|e| {
            StateError::InvalidState(format!(
                "object store read failed for {}: {e}",
                digest.as_str()
            ))
        })?;

        if expected_len > 0 && data.len() as u64 != expected_len {
            return Err(CoreError::CheckpointCorrupt {
                reason: format!(
                    "artifact {} truncated/size mismatch: expected {} bytes, got {}",
                    digest.as_str(),
                    expected_len,
                    data.len()
                ),
            }
            .into());
        }

        let actual_hex = hex::encode(Sha256::digest(&data));
        if actual_hex != digest.as_str() {
            return Err(CoreError::CheckpointCorrupt {
                reason: format!(
                    "artifact {} digest mismatch (bit-flip corruption): expected {}, actual {}",
                    digest.as_str(),
                    digest.as_str(),
                    actual_hex
                ),
            }
            .into());
        }

        Ok(data.to_vec())
    }

    async fn exists(&self, digest: &ContentDigest) -> Result<bool, StateError> {
        let path = self.object_path(digest);
        match self.store.head(&path).await {
            Ok(_) => Ok(true),
            Err(ObjectStoreError::NotFound { .. }) => Ok(false),
            Err(err) => Err(StateError::InvalidState(format!(
                "object store exists check failed: {err}"
            ))),
        }
    }

    async fn delete(&self, digest: &ContentDigest) -> Result<bool, StateError> {
        let path = self.object_path(digest);
        match self.store.head(&path).await {
            Ok(_) => {}
            Err(ObjectStoreError::NotFound { .. }) => return Ok(false),
            Err(err) => {
                return Err(StateError::InvalidState(format!(
                    "object store delete head failed: {err}"
                )));
            }
        }
        match self.store.delete(&path).await {
            Ok(()) => Ok(true),
            Err(ObjectStoreError::NotFound { .. }) => Ok(false),
            Err(err) => Err(StateError::InvalidState(format!(
                "object store delete failed: {err}"
            ))),
        }
    }

    async fn list_artifact_metadata(&self) -> Result<Vec<ArtifactMeta>, StateError> {
        let list_prefix = if self.prefix.is_empty() {
            ObjectPath::from("sha256")
        } else {
            ObjectPath::from(format!("{}/sha256", self.prefix))
        };
        let root_listing = self
            .store
            .list_with_delimiter(Some(&list_prefix))
            .await
            .map_err(|e| StateError::InvalidState(format!("object store list failed: {e}")))?;
        let mut out = Vec::new();
        for shard_prefix in root_listing.common_prefixes {
            let shard_listing = self
                .store
                .list_with_delimiter(Some(&shard_prefix))
                .await
                .map_err(|e| StateError::InvalidState(format!("object store list failed: {e}")))?;
            for meta in shard_listing.objects {
                let Some(file_name) = meta.location.filename() else {
                    continue;
                };
                let Ok(digest) = ContentDigest::new(file_name.to_string()) else {
                    continue;
                };
                let modified_at =
                    time::OffsetDateTime::from_unix_timestamp(meta.last_modified.timestamp())
                        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
                out.push(ArtifactMeta {
                    digest,
                    byte_len: meta.size,
                    modified_at,
                });
            }
        }
        Ok(out)
    }

    async fn health_check(&self) -> Result<ArtifactHealth, StateError> {
        let probe_path = ObjectPath::from(if self.prefix.is_empty() {
            "sha256/.health-probe".to_string()
        } else {
            format!("{}/sha256/.health-probe", self.prefix)
        });
        match self.store.head(&probe_path).await {
            Ok(_) | Err(ObjectStoreError::NotFound { .. }) => Ok(ArtifactHealth {
                healthy: true,
                backend: self.backend_label.to_string(),
                detail: self.redacted_desc.clone(),
            }),
            Err(err) => Ok(ArtifactHealth {
                healthy: false,
                backend: self.backend_label.to_string(),
                detail: format!("{} probe error: {err}", self.redacted_desc),
            }),
        }
    }

    async fn presign_get(
        &self,
        digest: &ContentDigest,
        ttl_secs: u64,
    ) -> Result<Option<String>, StateError> {
        if !(1..=3600).contains(&ttl_secs) {
            return Err(StateError::InvalidState(format!(
                "presign_get ttl_secs must be in 1..=3600, got {ttl_secs}"
            )));
        }
        let Some(ref signer) = self.signer else {
            return Ok(None);
        };
        let path = self.object_path(digest);
        let url = signer
            .signed_url(Method::GET, &path, Duration::from_secs(ttl_secs))
            .await
            .map_err(|e| StateError::InvalidState(format!("presign_get failed: {e}")))?;
        Ok(Some(url.to_string()))
    }
}
