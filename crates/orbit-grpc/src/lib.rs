//! Stage 2 remote worker gRPC/Protobuf bidirectional transport (`orbit.v1`).

pub mod pb {
    tonic::include_proto!("orbit.v1");
}

pub mod auth;
pub mod client;
pub mod server;
pub mod tls;

/// Default maximum gRPC message/frame size (4 MiB, matching `orbit-protocol` IPC limit).
pub const DEFAULT_MAX_GRPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum GrpcError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("tonic transport error: {0}")]
    Transport(#[from] tonic::transport::Error),
    #[error("tonic status error: {0}")]
    Status(#[from] tonic::Status),
    #[error("invalid TLS configuration: {0}")]
    TlsConfig(String),
    #[error("state store error: {0}")]
    State(#[from] orbit_state::StateError),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

pub use auth::{check_bearer_auth, BearerAuthConfig, BearerAuthInterceptor};
pub use client::{OrbitRemoteWorkerClient, RemoteClientConfig, RemoteTaskExecutor};
pub use server::{serve_grpc, GrpcServerConfig, OrbitWorkerServiceImpl, RemoteWorkerRegistry};
pub use tls::{ClientTlsConfig, ServerTlsConfig};
