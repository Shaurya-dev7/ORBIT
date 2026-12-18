//! ORBIT language-neutral v1 wire protocol contracts (zero network I/O).

pub mod error;
pub mod http_v1;
pub mod ipc_v1;

pub use error::ApiErrorResponse;
pub use http_v1::*;
pub use ipc_v1::{
    decode_frame, encode_frame, IpcEnvelope, IpcFrameError, IpcMessage, MAX_IPC_FRAME_BYTES,
    PROTOCOL_VERSION,
};

/// Canonical OpenAPI 3.1.0 specification for ORBIT's v1 HTTP control plane.
pub const OPENAPI_V1_JSON: &str = include_str!("../../../protocol/openapi/v1/openapi.json");
