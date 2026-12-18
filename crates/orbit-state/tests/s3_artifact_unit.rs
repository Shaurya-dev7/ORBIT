//! Always-run `$0` unit tests for S3 artifact store configuration, URL parsing,
//! secret/signature redaction, and offline SigV4 presigned GET generation.

use orbit_core::ContentDigest;
use orbit_state::{
    parse_artifact_store_url, redact_artifact_config, redact_presigned_url, ArtifactBackend,
    ArtifactStore, ObjectArtifactStore, S3ArtifactConfig,
};
use sha2::{Digest, Sha256};

#[test]
fn parse_artifact_store_url_supports_local_file_s3_and_rejects_unknown() {
    match parse_artifact_store_url("local:///tmp/orbit-data").unwrap() {
        ArtifactBackend::Local(p) => assert!(p.to_string_lossy().contains("orbit-data")),
        other => panic!("expected local backend, got {other:?}"),
    }
    match parse_artifact_store_url("file:///var/lib/orbit").unwrap() {
        ArtifactBackend::Local(p) => assert!(p.to_string_lossy().contains("orbit")),
        other => panic!("expected local backend, got {other:?}"),
    }
    match parse_artifact_store_url("s3://my-orbit-bucket").unwrap() {
        ArtifactBackend::S3(cfg) => {
            assert_eq!(cfg.bucket, "my-orbit-bucket");
            assert_eq!(cfg.prefix, "orbit-artifacts");
        }
        other => panic!("expected s3 backend, got {other:?}"),
    }
    match parse_artifact_store_url("s3://my-orbit-bucket/prod/v1").unwrap() {
        ArtifactBackend::S3(cfg) => {
            assert_eq!(cfg.bucket, "my-orbit-bucket");
            assert_eq!(cfg.prefix, "prod/v1");
        }
        other => panic!("expected s3 backend, got {other:?}"),
    }
    assert!(parse_artifact_store_url("s3://").is_err());
    assert!(parse_artifact_store_url("ftp://example.com/artifacts").is_err());
}

#[test]
fn redaction_hides_s3_secrets_and_sigv4_query_parameters() {
    let cfg = S3ArtifactConfig {
        bucket: "orbit-prod".to_string(),
        prefix: "blobs".to_string(),
        region: "us-east-1".to_string(),
        endpoint: Some("https://user:pass@r2.example.com".to_string()),
        access_key_id: Some("AKIAIOSFODNN7EXAMPLE".to_string()),
        secret_access_key: Some("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string()),
        allow_http: false,
        virtual_hosted_style: false,
        multipart_threshold_bytes: 8 * 1024 * 1024,
    };
    let redacted = redact_artifact_config(&cfg);
    assert!(redacted.contains("s3://orbit-prod/blobs"));
    assert!(!redacted.contains("wJalrXUtnFEMI"));
    assert!(!redacted.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(!redacted.contains(":pass@"));

    let signed = "https://s3.example.com/b/k?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIA%2F2026&X-Amz-Signature=deadbeef123456&X-Amz-Expires=60";
    let clean = redact_presigned_url(signed);
    assert!(!clean.contains("deadbeef123456"));
    assert!(!clean.contains("AKIA%2F2026"));
    assert!(clean.contains("X-Amz-Signature=[REDACTED]"));
    assert!(clean.contains("X-Amz-Credential=[REDACTED]"));
    assert!(clean.contains("X-Amz-Expires=60"));
}

#[tokio::test]
async fn s3_builder_generates_offline_sigv4_presigned_get_and_validates_ttl() {
    let cfg = S3ArtifactConfig {
        bucket: "orbit-unit-test".to_string(),
        prefix: "artifacts".to_string(),
        region: "us-east-1".to_string(),
        endpoint: Some("http://127.0.0.1:9000".to_string()),
        access_key_id: Some("minioadmin".to_string()),
        secret_access_key: Some("minioadminsecret".to_string()),
        allow_http: true,
        virtual_hosted_style: false,
        multipart_threshold_bytes: 8 * 1024 * 1024,
    };
    let store = ObjectArtifactStore::from_s3_config(&cfg).expect("s3 builder");
    let digest = ContentDigest::new(hex::encode(Sha256::digest(b"hello orbit s3"))).unwrap();

    // TTL bounds strictly enforced (1..=3600)
    assert!(store.presign_get(&digest, 0).await.is_err());
    assert!(store.presign_get(&digest, 3601).await.is_err());

    let url = store
        .presign_get(&digest, 300)
        .await
        .expect("presign ok")
        .expect("s3 returns signed URL");
    assert!(url.contains("X-Amz-Signature="), "missing sig: {url}");
    assert!(url.contains(digest.as_str()), "missing digest key: {url}");
    assert!(!url.contains("minioadminsecret"), "secret leaked into URL!");
}
