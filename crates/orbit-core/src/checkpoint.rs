//! Durable step checkpoints and execution mode transparency (`REQ-REC-003`, `REQ-REC-004`, `REQ-REP-005`).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::budget::NanoUsd;
use crate::error::CoreError;
use crate::ids::{AttemptEpoch, ContentDigest, StepKey, TaskId};

/// Execution mode tagged on all traces and replay outputs (`REQ-REP-005`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    #[default]
    Live,
    RecordedReplay,
    HybridFork,
}

/// Kind of durable checkpoint (`REQ-REC-003`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    Step,
    LlmResponse,
    ToolResponse,
}

/// Storage reference for checkpoint/receipt payloads, keeping large blobs out of relational DB rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "storage", rename_all = "snake_case")]
pub enum PayloadRef {
    Inline {
        media_type: String,
        body: String,
    },
    Blob {
        digest: ContentDigest,
        media_type: String,
        byte_len: u64,
    },
}

/// Durable, checksummed, schema-versioned checkpoint record (`REQ-REC-003`, `REQ-REC-004`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub task_id: TaskId,
    pub step_key: StepKey,
    pub attempt_epoch: AttemptEpoch,
    pub schema_version: u32,
    pub kind: CheckpointKind,
    pub payload_ref: PayloadRef,
    pub payload_digest: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_digest: Option<ContentDigest>,
    pub cost_nano_usd: NanoUsd,
    pub created_at: OffsetDateTime,
}

impl CheckpointRecord {
    /// Validates schema compatibility and payload integrity before resuming a task (`REQ-REC-004`).
    ///
    /// Both `CheckpointIncompatible` and `CheckpointCorrupt` are non-retryable.
    pub fn validate_for_resume(
        &self,
        expected_schema_version: u32,
        observed_digest: &ContentDigest,
    ) -> Result<(), CoreError> {
        if self.schema_version != expected_schema_version {
            return Err(CoreError::CheckpointIncompatible {
                reason: format!(
                    "checkpoint step '{}' has schema_version {}, expected {}",
                    self.step_key, self.schema_version, expected_schema_version
                ),
            });
        }

        if &self.payload_digest != observed_digest {
            return Err(CoreError::CheckpointCorrupt {
                reason: format!(
                    "checkpoint step '{}' digest mismatch: expected {}, observed {}",
                    self.step_key, self.payload_digest, observed_digest
                ),
            });
        }

        if let PayloadRef::Blob { digest, .. } = &self.payload_ref {
            if digest != observed_digest {
                return Err(CoreError::CheckpointCorrupt {
                    reason: format!(
                        "checkpoint step '{}' blob ref digest {} does not match observed {}",
                        self.step_key, digest, observed_digest
                    ),
                });
            }
        }

        Ok(())
    }

    /// Validates schema, payload integrity, and optional request digest for deterministic replay (`REQ-REP-003`).
    pub fn validate_for_replay(
        &self,
        expected_schema_version: u32,
        observed_payload_digest: &ContentDigest,
        incoming_request_digest: Option<&ContentDigest>,
    ) -> Result<(), CoreError> {
        self.validate_for_resume(expected_schema_version, observed_payload_digest)?;
        if let (Some(expected_req), Some(observed_req)) =
            (&self.request_digest, incoming_request_digest)
        {
            if expected_req != observed_req {
                return Err(CoreError::ReplayDivergence {
                    step_key: self.step_key.as_str().to_string(),
                    expected_digest: expected_req.as_str().to_string(),
                    observed_digest: observed_req.as_str().to_string(),
                });
            }
        }
        Ok(())
    }
}
