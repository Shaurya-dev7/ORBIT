//! Language-neutral Local IPC framed message envelope (`v1`) for Unix domain sockets
//! and Windows named pipes.

use orbit_core::{
    AttemptEpoch, BarrierId, Capability, CheckpointKind, ContentDigest, EffectId, ExecutionMode,
    IdempotencyKey, NanoUsd, PayloadRef, StepKey, TaskId,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::error::ApiErrorResponse;
use crate::http_v1::{CheckpointDto, EffectOutcomeKind};

/// Current Local IPC protocol version string.
pub const PROTOCOL_VERSION: &str = "v1";

/// Default maximum Local IPC frame payload size (4 MiB).
pub const MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Errors returned by pure IPC frame encoding/decoding.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IpcFrameError {
    #[error("frame payload length {len} exceeds max allowed {max} bytes")]
    FrameTooLarge { len: usize, max: usize },

    #[error("truncated IPC frame: expected {expected} bytes, got {actual}")]
    TruncatedFrame { expected: usize, actual: usize },

    #[error("unsupported protocol_version '{0}' (expected '{PROTOCOL_VERSION}')")]
    UnsupportedVersion(String),

    #[error("IPC JSON serialization error: {0}")]
    Json(String),
}

/// Top-level Local IPC envelope carrying correlation, fencing, and version metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcEnvelope {
    pub protocol_version: String,
    pub request_id: Uuid,
    pub correlation_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_epoch: Option<AttemptEpoch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traceparent: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub sent_at: OffsetDateTime,
    pub payload: IpcMessage,
}

/// Tagged Local IPC message variants (`#[serde(tag = "type", rename_all = "snake_case")]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcMessage {
    WorkerRegister {
        worker_id: Uuid,
        #[serde(default)]
        runtime: String,
        pid: u32,
        capabilities: Vec<String>,
        #[serde(default = "default_one")]
        max_concurrent_tasks: u32,
        #[serde(default)]
        capabilities_tags: Vec<String>,
    },
    WorkerShutdown {
        #[serde(default)]
        reason: String,
    },
    WorkerHeartbeat {
        worker_id: Uuid,
        active_tasks: Vec<TaskId>,
    },
    TaskDispatch {
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        entrypoint: String,
        input: serde_json::Value,
        #[serde(default)]
        checkpoints: Vec<CheckpointDto>,
        #[serde(default)]
        execution_mode: ExecutionMode,
        #[serde(default)]
        fork_after_step: Option<String>,
        #[serde(default)]
        dependency_outputs: serde_json::Value,
        #[serde(default)]
        barrier_results: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_token: Option<String>,
    },
    TaskWaitSync {
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        barrier_id: BarrierId,
    },
    TaskCancel {
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
        grace_ms: u64,
    },
    CheckpointCommit {
        step_key: StepKey,
        schema_version: u32,
        kind: CheckpointKind,
        payload_ref: PayloadRef,
        payload_digest: ContentDigest,
        #[serde(default)]
        request_digest: Option<ContentDigest>,
        cost_nano_usd: NanoUsd,
    },
    EffectBegin {
        effect_id: EffectId,
        capability: Capability,
        idempotency_key: IdempotencyKey,
        request_digest: ContentDigest,
    },
    EffectComplete {
        effect_id: EffectId,
        outcome: EffectOutcomeKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receipt_ref: Option<PayloadRef>,
    },
    TaskComplete {
        output: serde_json::Value,
    },
    TaskFail {
        code: String,
        message: String,
        retryable: bool,
    },
    Ack {
        acked_request_id: Uuid,
    },
    Error {
        error: ApiErrorResponse,
    },
}

const fn default_one() -> u32 {
    1
}

/// Encodes an [`IpcEnvelope`] as `[u32 big-endian length][UTF-8 JSON bytes]`,
/// rejecting payloads larger than `max_bytes` before returning a frame.
pub fn encode_frame(envelope: &IpcEnvelope, max_bytes: usize) -> Result<Vec<u8>, IpcFrameError> {
    if envelope.protocol_version != PROTOCOL_VERSION {
        return Err(IpcFrameError::UnsupportedVersion(
            envelope.protocol_version.clone(),
        ));
    }
    let json = serde_json::to_vec(envelope).map_err(|e| IpcFrameError::Json(e.to_string()))?;
    if json.len() > max_bytes || json.len() > u32::MAX as usize {
        return Err(IpcFrameError::FrameTooLarge {
            len: json.len(),
            max: max_bytes,
        });
    }
    let len_be = (json.len() as u32).to_be_bytes();
    let mut out = Vec::with_capacity(4 + json.len());
    out.extend_from_slice(&len_be);
    out.extend_from_slice(&json);
    Ok(out)
}

/// Validates the 4-byte `u32` big-endian length header **before** allocating or parsing JSON,
/// rejecting oversized frames immediately.
pub fn decode_frame(frame: &[u8], max_bytes: usize) -> Result<IpcEnvelope, IpcFrameError> {
    if frame.len() < 4 {
        return Err(IpcFrameError::TruncatedFrame {
            expected: 4,
            actual: frame.len(),
        });
    }
    let payload_len = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    if payload_len > max_bytes {
        return Err(IpcFrameError::FrameTooLarge {
            len: payload_len,
            max: max_bytes,
        });
    }
    let total_expected = 4 + payload_len;
    if frame.len() < total_expected {
        return Err(IpcFrameError::TruncatedFrame {
            expected: total_expected,
            actual: frame.len(),
        });
    }
    let envelope: IpcEnvelope = serde_json::from_slice(&frame[4..total_expected])
        .map_err(|e| IpcFrameError::Json(e.to_string()))?;
    if envelope.protocol_version != PROTOCOL_VERSION {
        return Err(IpcFrameError::UnsupportedVersion(envelope.protocol_version));
    }
    Ok(envelope)
}
