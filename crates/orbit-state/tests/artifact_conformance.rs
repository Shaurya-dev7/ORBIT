//! Backend-agnostic `ArtifactStore` conformance suite (`Step 5.2`).
//!
//! Runs unconditionally at `$0` against:
//! - `LocalArtifactStore`
//! - `ObjectArtifactStore` over `object_store::memory::InMemory`
//!
//! Runs against live MinIO / S3 when `ORBIT_TEST_S3_BUCKET` and `ORBIT_TEST_S3_ENDPOINT` are set.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use object_store::memory::InMemory;
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};
use orbit_core::{ContentDigest, PayloadRef};
use orbit_state::{
    ArtifactStore, LocalArtifactStore, ObjectArtifactStore, S3ArtifactConfig, StateError,
};

type TamperFn =
    Arc<dyn Fn(ContentDigest, Vec<u8>) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

async fn run_artifact_conformance(store: Arc<dyn ArtifactStore>, tamper: Option<TamperFn>) {
    // 1. Put -> Get round-trip and digest parity
    let data = b"orbit-artifact-conformance-payload-12345".to_vec();
    let pref = store.put_bytes(&data).await.expect("put_bytes ok");
    let (digest, byte_len) = match &pref {
        PayloadRef::Blob {
            digest, byte_len, ..
        } => (digest.clone(), *byte_len),
        other => panic!("expected PayloadRef::Blob, got {other:?}"),
    };
    assert_eq!(byte_len, data.len() as u64);
    assert!(store.exists(&digest).await.unwrap());
    let loaded = store.get_bytes(&pref).await.expect("get_bytes ok");
    assert_eq!(loaded, data);

    // 2. Idempotent duplicate put returns identical PayloadRef
    let pref2 = store.put_bytes(&data).await.expect("idempotent put ok");
    assert_eq!(pref, pref2);

    // 3. Multipart streaming upload path (256 KiB blob > 64 KiB threshold)
    let large_data: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
    let large_ref = store
        .put_bytes(&large_data)
        .await
        .expect("multipart put ok");
    let large_loaded = store.get_bytes(&large_ref).await.expect("multipart get ok");
    assert_eq!(large_loaded.len(), large_data.len());
    assert_eq!(large_loaded, large_data);

    // 4. Tamper detection: bit-flip AND truncation must fail closed
    if let Some(tamper_fn) = tamper {
        let bitflip_payload = b"bitflip-test-payload-abcdef".to_vec();
        let bf_ref = store.put_bytes(&bitflip_payload).await.unwrap();
        let bf_digest = match &bf_ref {
            PayloadRef::Blob { digest, .. } => digest.clone(),
            _ => unreachable!(),
        };
        let mut flipped = bitflip_payload.clone();
        flipped[0] ^= 0xFF;
        tamper_fn(bf_digest.clone(), flipped).await;
        assert!(
            store.get_bytes(&bf_ref).await.is_err(),
            "bit-flip corruption must fail closed"
        );

        let trunc_payload = b"truncation-test-payload-0123456789".to_vec();
        let tr_ref = store.put_bytes(&trunc_payload).await.unwrap();
        let tr_digest = match &tr_ref {
            PayloadRef::Blob { digest, .. } => digest.clone(),
            _ => unreachable!(),
        };
        tamper_fn(tr_digest, trunc_payload[..8].to_vec()).await;
        assert!(
            store.get_bytes(&tr_ref).await.is_err(),
            "truncation must fail closed"
        );
    }

    // 5. Delete, absent delete, missing-object error, and health_check
    assert!(store.delete(&digest).await.unwrap());
    assert!(!store.delete(&digest).await.unwrap());
    assert!(!store.exists(&digest).await.unwrap());
    assert!(matches!(
        store.get_bytes(&pref).await,
        Err(StateError::NotFound(_))
    ));
    let health = store.health_check().await.expect("health_check ok");
    assert!(health.healthy, "expected healthy: {health:?}");
    assert_eq!(health.backend, store.backend_name());
}

#[tokio::test]
async fn artifact_conformance_local() {
    let dir = tempfile::tempdir().unwrap();
    let local = Arc::new(LocalArtifactStore::new(dir.path()));
    let root = dir.path().join("artifacts");
    let tamper: TamperFn = Arc::new(move |digest, bytes| {
        let p = root.join(&digest.as_str()[..2]).join(digest.as_str());
        Box::pin(async move {
            std::fs::write(p, bytes).unwrap();
        })
    });
    run_artifact_conformance(local, Some(tamper)).await;
}

#[tokio::test]
async fn artifact_conformance_object_in_memory() {
    let mem = Arc::new(InMemory::new());
    let obj_store = Arc::new(ObjectArtifactStore::from_object_store(
        mem.clone() as Arc<dyn ObjectStore>,
        "orbit-test",
        64 * 1024, // force multipart path on 256 KiB blob
    ));
    let tamper_store = obj_store.clone();
    let tamper: TamperFn = Arc::new(move |digest, bytes| {
        let mem = mem.clone();
        let path = tamper_store.object_path(&digest);
        Box::pin(async move {
            mem.put(&path, PutPayload::from(Bytes::from(bytes)))
                .await
                .unwrap();
        })
    });
    run_artifact_conformance(obj_store, Some(tamper)).await;
}

#[tokio::test]
async fn artifact_conformance_s3_live() {
    let (Ok(bucket), Ok(endpoint)) = (
        std::env::var("ORBIT_TEST_S3_BUCKET"),
        std::env::var("ORBIT_TEST_S3_ENDPOINT"),
    ) else {
        println!(
            "SKIPPED artifact_conformance_s3_live: ORBIT_TEST_S3_BUCKET / ORBIT_TEST_S3_ENDPOINT not set"
        );
        return;
    };
    let cfg = S3ArtifactConfig {
        bucket,
        endpoint: Some(endpoint),
        allow_http: true,
        // AWS S3 requires non-final multipart parts to be >= 5 MiB.
        multipart_threshold_bytes: 5 * 1024 * 1024,
        ..Default::default()
    };
    let store = Arc::new(ObjectArtifactStore::from_s3_config(&cfg).expect("connect s3"));
    run_artifact_conformance(store.clone(), None).await;

    // Also exercise real 2-part S3 multipart upload (5 MiB + 1 KiB).
    let multipart_data: Vec<u8> = (0..(5 * 1024 * 1024 + 1024))
        .map(|i| (i % 251) as u8)
        .collect();
    let mp_ref = store
        .put_bytes(&multipart_data)
        .await
        .expect("5MiB+1KiB s3 multipart put ok");
    let mp_loaded = store
        .get_bytes(&mp_ref)
        .await
        .expect("5MiB+1KiB s3 multipart get ok");
    assert_eq!(mp_loaded.len(), multipart_data.len());
    assert_eq!(mp_loaded, multipart_data);
    if let PayloadRef::Blob { digest, .. } = mp_ref {
        assert!(store.delete(&digest).await.unwrap());
    }
}
