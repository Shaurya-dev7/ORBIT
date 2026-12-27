//! ORBIT Stage 1 Axum HTTP/JSON Control Plane.

pub mod auth;
pub mod handlers;
pub mod metrics_prom;
pub mod password;
pub mod rate_limit;
pub mod router;

pub use auth::{AuthConfig, AuthMode, OidcConfig};
pub use handlers::{inject_dag_child_contexts, AppState};
pub use rate_limit::{ApiRateLimitConfig, ApiRateLimiter, OpsRuntimeState};
pub use router::build_router;
