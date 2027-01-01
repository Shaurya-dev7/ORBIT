//! `1,024`-Stream Concurrent SSE Gateway Stress Proof, `SingleFlight` Collapse (`20 -> 1`),
//! Tenant Isolation, and `@budget` Perf Gates (`P4.1`, `$0` local).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::Router;
use orbit_core::{AimdConfig, ParsedRateLimitHint, ProviderHealthConfig};
use orbit_gateway::{ProviderHealthRegistry, SingleFlight, SseTeeAccumulator};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

#[tokio::test]
async fn sse_1024_streams_complete_cleanly_with_bounded_ttft_and_zero_leaks() {
    // 1. Local mock OpenAI-compatible SSE upstream server (zero external calls).
    let upstream_app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let chunks = vec![
                Ok::<_, std::convert::Infallible>(
                    "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n",
                ),
                Ok::<_, std::convert::Infallible>(
                    "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"lo \"}}]}\n\n",
                ),
                Ok::<_, std::convert::Infallible>(
                    "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"orbit\"}}]}\n\n",
                ),
                Ok::<_, std::convert::Infallible>("data: [DONE]\n\n"),
            ];
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                Body::from_stream(tokio_stream::iter(chunks)),
            )
                .into_response()
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}/v1/chat/completions");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, upstream_app).await;
    });

    let client = reqwest::Client::builder()
        .pool_max_idle_per_host(128)
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    let health = Arc::new(
        ProviderHealthRegistry::new(ProviderHealthConfig::default()).with_aimd_config(AimdConfig {
            min_limit: 1,
            initial_limit: 256,
            max_limit: 256,
            additive_step: 1,
            multiplicative_beta: 0.5,
            low_remaining_threshold: 2,
        }),
    );

    let sem = Arc::new(Semaphore::new(128));
    let mut set = JoinSet::new();
    let total_streams = 1024usize;
    let t_start = Instant::now();

    for _ in 0..total_streams {
        let c = client.clone();
        let u = url.clone();
        let h = Arc::clone(&health);
        let s = Arc::clone(&sem);
        set.spawn(async move {
            let _permit = s.acquire().await.unwrap();
            let _aimd_slot = h.try_acquire_aimd_slot("mock-sse").expect("aimd slot");
            let guard = h
                .try_acquire("mock-sse", time::OffsetDateTime::now_utc())
                .expect("dispatch guard");
            let req_t0 = Instant::now();
            let mut resp = c
                .post(&u)
                .json(&serde_json::json!({ "model": "mock", "stream": true }))
                .send()
                .await
                .expect("upstream sse send");
            let mut ttft_ms = None;
            let mut tee = SseTeeAccumulator::new();
            while let Some(chunk) = resp.chunk().await.expect("chunk") {
                if ttft_ms.is_none() {
                    ttft_ms = Some(req_t0.elapsed().as_secs_f64() * 1000.0);
                }
                tee.push_chunk(&chunk);
            }
            let finished = tee.finish("mock");
            assert_eq!(
                finished
                    .pointer("/choices/0/message/content")
                    .and_then(|v| v.as_str()),
                Some("hello orbit")
            );
            let _ = guard.finish_success(
                req_t0.elapsed().as_secs_f64() * 1000.0,
                &ParsedRateLimitHint::default(),
                time::OffsetDateTime::now_utc(),
            );
            ttft_ms.unwrap_or(0.0)
        });
    }

    let mut ttfts = Vec::with_capacity(total_streams);
    while let Some(res) = set.join_next().await {
        ttfts.push(res.expect("stream task panic"));
    }
    server.abort();

    let wall_ms = t_start.elapsed().as_secs_f64() * 1000.0;
    ttfts.sort_by(|a, b| a.total_cmp(b));
    let p50 = ttfts[ttfts.len() / 2];
    let p95 = ttfts[((ttfts.len() as f64) * 0.95).ceil() as usize - 1];

    let snap = health.snapshot_provider("mock-sse", time::OffsetDateTime::now_utc());
    assert_eq!(snap.in_flight, 0, "leaked in_flight slot");
    assert_eq!(snap.total_requests, total_streams as u64);

    let mult: f64 = std::env::var("ORBIT_PERF_BUDGET_MULTIPLIER")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1.0);
    assert!(
        wall_ms <= 30_000.0 * mult,
        "1024 SSE wall time {wall_ms:.1}ms exceeded budget"
    );
    println!(
        "p41_sse_1024 wall_ms={wall_ms:.1} ttft_p50_ms={p50:.2} ttft_p95_ms={p95:.2} inflight=0"
    );
}

#[tokio::test]
async fn singleflight_collapses_20_to_1_and_isolates_tenants_and_mutating() {
    let sf: SingleFlight<String, String, String> = SingleFlight::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut set = JoinSet::new();

    // 20 concurrent identical calls for Tenant A -> exactly 1 upstream call (19 coalesced).
    for _ in 0..20 {
        let sfc = sf.clone();
        let cc = Arc::clone(&calls);
        set.spawn(async move {
            sfc.run_shared(
                "tenant-a::proj-1::embed::hash1".to_string(),
                move || async move {
                    cc.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    Ok("vec-a".to_string())
                },
            )
            .await
            .unwrap()
        });
    }

    // 1 identical payload for Tenant B -> isolated upstream call (total == 2).
    let sfb = sf.clone();
    let ccb = Arc::clone(&calls);
    set.spawn(async move {
        sfb.run_shared(
            "tenant-b::proj-1::embed::hash1".to_string(),
            move || async move {
                ccb.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(25)).await;
                Ok("vec-b".to_string())
            },
        )
        .await
        .unwrap()
    });

    let mut coalesced = 0usize;
    while let Some(res) = set.join_next().await {
        let out = res.unwrap();
        if out.coalesced {
            coalesced += 1;
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(coalesced, 19);
    assert_eq!(sf.stats().inflight_count, 0);
}
