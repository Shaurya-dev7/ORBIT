//! Constant-time Bearer token authentication for `orbit-grpc`.

use subtle::ConstantTimeEq;
use tonic::metadata::MetadataValue;
use tonic::service::Interceptor;
use tonic::{Request, Status};

/// Server-side Bearer token configuration.
#[derive(Clone)]
pub struct BearerAuthConfig {
    token: String,
}

impl std::fmt::Debug for BearerAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BearerAuthConfig")
            .field("token", &"<redacted>")
            .finish()
    }
}

impl BearerAuthConfig {
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
        }
    }

    /// Constant-time token verification (`subtle::ConstantTimeEq`).
    #[must_use]
    pub fn verify(&self, presented: &str) -> bool {
        let expected = self.token.as_bytes();
        let actual = presented.as_bytes();
        if expected.len() != actual.len() {
            return false;
        }
        expected.ct_eq(actual).into()
    }
}

/// Verifies `authorization: Bearer <token>` metadata on an incoming gRPC request.
pub fn check_bearer_auth<T>(
    expected: Option<&BearerAuthConfig>,
    req: &Request<T>,
) -> Result<(), Status> {
    let Some(cfg) = expected else {
        return Ok(());
    };
    let header = req
        .metadata()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| Status::unauthenticated("missing authorization metadata"))?;

    let token = header
        .strip_prefix("Bearer ")
        .or_else(|| header.strip_prefix("bearer "))
        .ok_or_else(|| Status::unauthenticated("invalid authorization scheme; expected Bearer"))?;

    if !cfg.verify(token) {
        return Err(Status::unauthenticated("invalid worker bearer token"));
    }
    Ok(())
}

/// Outbound Tonic client interceptor injecting `authorization: Bearer <token>`.
#[derive(Clone)]
pub struct BearerAuthInterceptor {
    header_value: Option<MetadataValue<tonic::metadata::Ascii>>,
}

impl BearerAuthInterceptor {
    pub fn new(token: Option<&str>) -> Result<Self, Status> {
        let header_value = match token {
            Some(tok) => {
                let raw = format!("Bearer {tok}");
                let val: MetadataValue<tonic::metadata::Ascii> = raw
                    .parse()
                    .map_err(|_| Status::invalid_argument("invalid bearer token characters"))?;
                Some(val)
            }
            None => None,
        };
        Ok(Self { header_value })
    }
}

impl Interceptor for BearerAuthInterceptor {
    fn call(&mut self, mut req: Request<()>) -> Result<Request<()>, Status> {
        if let Some(ref val) = self.header_value {
            req.metadata_mut().insert("authorization", val.clone());
        }
        Ok(req)
    }
}
