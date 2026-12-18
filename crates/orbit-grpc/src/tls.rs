//! TLS and mutual TLS (mTLS) helpers for `orbit-grpc`.

use std::path::Path;

use tonic::transport::{
    Certificate, ClientTlsConfig as TonicClientTls, Identity, ServerTlsConfig as TonicServerTls,
};

use crate::GrpcError;

/// Server-side TLS / optional mTLS configuration.
#[derive(Debug, Clone)]
pub struct ServerTlsConfig {
    pub cert_pem: Vec<u8>,
    pub key_pem: Vec<u8>,
    /// Optional PEM-encoded CA certificate for verifying client certificates (mTLS).
    pub client_ca_pem: Option<Vec<u8>>,
}

impl ServerTlsConfig {
    pub fn from_files(
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
        client_ca_path: Option<&Path>,
    ) -> Result<Self, GrpcError> {
        let cert_pem = std::fs::read(cert_path)?;
        let key_pem = std::fs::read(key_path)?;
        let client_ca_pem = match client_ca_path {
            Some(p) => Some(std::fs::read(p)?),
            None => None,
        };
        Ok(Self {
            cert_pem,
            key_pem,
            client_ca_pem,
        })
    }

    pub fn to_tonic(&self) -> Result<TonicServerTls, GrpcError> {
        let identity = Identity::from_pem(&self.cert_pem, &self.key_pem);
        let mut tls = TonicServerTls::new().identity(identity);
        if let Some(ref ca_pem) = self.client_ca_pem {
            tls = tls.client_ca_root(Certificate::from_pem(ca_pem));
        }
        Ok(tls)
    }
}

/// Client-side TLS / optional mTLS configuration.
#[derive(Debug, Clone)]
pub struct ClientTlsConfig {
    pub ca_pem: Vec<u8>,
    pub domain_name: String,
    /// Optional `(cert_pem, key_pem)` client identity for mTLS.
    pub client_identity_pem: Option<(Vec<u8>, Vec<u8>)>,
}

impl ClientTlsConfig {
    pub fn from_files(
        ca_path: impl AsRef<Path>,
        domain_name: impl Into<String>,
        client_cert_path: Option<&Path>,
        client_key_path: Option<&Path>,
    ) -> Result<Self, GrpcError> {
        let ca_pem = std::fs::read(ca_path)?;
        let client_identity_pem = match (client_cert_path, client_key_path) {
            (Some(c), Some(k)) => Some((std::fs::read(c)?, std::fs::read(k)?)),
            (None, None) => None,
            _ => {
                return Err(GrpcError::TlsConfig(
                    "both client_cert and client_key must be provided for mTLS".into(),
                ));
            }
        };
        Ok(Self {
            ca_pem,
            domain_name: domain_name.into(),
            client_identity_pem,
        })
    }

    pub fn to_tonic(&self) -> Result<TonicClientTls, GrpcError> {
        let mut tls = TonicClientTls::new()
            .ca_certificate(Certificate::from_pem(&self.ca_pem))
            .domain_name(&self.domain_name);
        if let Some((ref cert, ref key)) = self.client_identity_pem {
            tls = tls.identity(Identity::from_pem(cert, key));
        }
        Ok(tls)
    }
}
