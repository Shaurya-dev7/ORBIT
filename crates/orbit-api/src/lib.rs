//! ORBIT Stage 1 Axum HTTP/JSON Control Plane.

pub mod auth;
pub mod handlers;
pub mod router;

pub use auth::{AuthConfig, AuthMode, OidcConfig};
pub use handlers::AppState;
pub use router::build_router;
