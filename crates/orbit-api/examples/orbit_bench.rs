//! Repeatable Rust Kernel & Storage Benchmark Suite (Phase 2 Step 2.6).
//!
//! Run with:
//! `cargo run --release -p orbit-api --example orbit_bench`

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, CheckpointKind, CheckpointRecord, ContentDigest, GrantId, IdempotencyKey,
    NanoUsd, PayloadRef, StepKey, TaskId, TaskState, TaskTransitionTrigger, WildcardPolicy,
    WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, LlmProxyRequest, PricingTable, RateLimitConfig, RateLimitShaper,
    SecretVault,
};
use orbit_protocol::TaskPriority;
use orbit_state::{
    LocalArtifactStore, SqliteConfig, SqliteStore, SqliteSynchronousMode, StateStore,
    SubmitTaskParams,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Serialize)]
struct LatencyStats {
    samples: usize,
    p50_ms: f64,
    p95_ms: f64,
    mean_ms: f64,
}

#[derive(Serialize)]
struct RustBenchmarkReport {
    sqlite_version: String,
    sqlite_synchronous_mode: String,
    direct_mock_llm: LatencyStats,
    gateway_mediated_llm: LatencyStats,
    gateway_overhead_p50_ms: f64,
    gateway_overhead_p95_ms: f64,
    sqlite_write_ops_per_sec: f64,
    sqlite_read_ops_per_sec_4_readers: f64,
    checkpoint_inline_commit: LatencyStats,
    checkpoint_32k_artifact_commit: LatencyStats,
    worker_crash_recovery: LatencyStats,
}

fn summarize_us(mut samples_us: Vec<u64>) -> LatencyStats {
    samples_us.sort_unstable();
    let n = samples_us.len();
    let p50 = samples_us[n / 2] as f64 / 1000.0;
    let p95_idx = ((n as f64) * 0.95).ceil() as usize;
    let p95 = samples_us[p95_idx.saturating_sub(1).min(n - 1)] as f64 / 1000.0;
    let mean = (samples_us.iter().sum::<u64>() as f64 / n as f64) / 1000.0;
    LatencyStats {
        samples: n,
        p50_ms: (p50 * 1000.0).round() / 1000.0,
        p95_ms: (p95 * 1000.0).round() / 1000.0,
        mean_ms: (mean * 1000.0).round() / 1000.0,
    }
}

async fn mock_chat() -> Json<serde_json::Value> {
    Json(json!({
        "id": "chatcmpl-bench",
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": "ok" } }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 2 }
    }))
}

fn find_mock_worker_bin() -> PathBuf {
    let name = if cfg!(windows) {
        "orbit_mock_worker.exe"
    } else {
        "orbit_mock_worker"
    };
    let mut exe = std::env::current_exe().unwrap();
    // target/release/examples/orbit_bench -> target/release/
    exe.pop();
    exe.pop();
    let candidate = exe.join(name);
    if candidate.exists() {
        return candidate;
    }
    PathBuf::from(name)
}

#[tokio::main]
async fn main() {
    let mock_app = Router::new().route("/chat/completions", post(mock_chat));
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });
    let upstream_url = format!("http://{mock_addr}");

    // 1. Direct Mock LLM HTTP baseline (200 calls)
    let http = reqwest::Client::new();
    let direct_url = format!("{upstream_url}/chat/completions");
    let body = json!({
        "model": "gpt-4o-mini",
        "messages": [{"role": "user", "content": "bench"}]
    });
    // Warmup
    for _ in 0..10 {
        let _ = http.post(&direct_url).json(&body).send().await.unwrap();
    }
    let mut direct_us = Vec::with_capacity(200);
    for _ in 0..200 {
        let t0 = Instant::now();
        let resp = http.post(&direct_url).json(&body).send().await.unwrap();
        let _ = resp.bytes().await.unwrap();
        direct_us.push(t0.elapsed().as_micros() as u64);
    }
    let direct_stats = summarize_us(direct_us);

    // 2. Gateway-mediated LLM calls (200 calls)
    let tmp = TempDir::new().unwrap();
    let sync_mode = SqliteSynchronousMode::from_env();
    let store = Arc::new(
        SqliteStore::connect_with_config(
            &tmp.path().join("bench.db"),
            SqliteConfig {
                synchronous_mode: sync_mode,
                ..Default::default()
            },
        )
        .await
        .unwrap(),
    );
    let sqlite_version = store.sqlite_version().await.unwrap();
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));

    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("gpt-4o-mini", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(2),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();

    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "bench-agent".into(),
            runtime: "mock".into(),
            entrypoint: "bench".into(),
            capability_ceiling: caps.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("bench-gw").unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    let gw = LlmGateway::new(
        store.clone(),
        GatewayConfig {
            upstream_url,
            max_identical_calls: 10_000,
            ..Default::default()
        },
        Arc::new(SecretVault::new()),
        Arc::new(RateLimitShaper::new(RateLimitConfig {
            rpm: 1_000_000,
            tpm: 100_000_000,
            window: Duration::from_secs(60),
        })),
        PricingTable::default(),
    )
    .unwrap();

    let mut gw_us = Vec::with_capacity(200);
    for i in 0..200 {
        let req_body = json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": format!("bench {i}")}]
        });
        let t0 = Instant::now();
        let _ = gw
            .chat_completions(LlmProxyRequest {
                task_id,
                attempt_epoch: AttemptEpoch::new(1),
                step_key: None,
                priority: TaskPriority::Normal,
                body: req_body,
            })
            .await
            .unwrap();
        gw_us.push(t0.elapsed().as_micros() as u64);
    }
    let gw_stats = summarize_us(gw_us);

    // 3. Checkpoint persistence latency (inline & 32 KiB artifact-backed)
    let mut inline_us = Vec::with_capacity(100);
    for i in 0..100 {
        let body_str = json!({"i": i}).to_string();
        let digest = ContentDigest::new(hex::encode(Sha256::digest(body_str.as_bytes()))).unwrap();
        let cp = CheckpointRecord {
            task_id,
            step_key: StepKey::new(format!("inline_{i}")).unwrap(),
            attempt_epoch: AttemptEpoch::new(1),
            schema_version: 1,
            kind: CheckpointKind::Step,
            payload_ref: PayloadRef::Inline {
                media_type: "application/json".into(),
                body: body_str,
            },
            payload_digest: digest,
            request_digest: None,
            cost_nano_usd: NanoUsd::ZERO,
            created_at: now,
        };
        let t0 = Instant::now();
        store.commit_checkpoint(&cp, now).await.unwrap();
        inline_us.push(t0.elapsed().as_micros() as u64);
    }

    let blob_payload = vec![b'Z'; 32 * 1024];
    let mut blob_us = Vec::with_capacity(50);
    for i in 0..50 {
        let t0 = Instant::now();
        let (digest, byte_len) = artifacts.put_bytes(&blob_payload).unwrap();
        let cp = CheckpointRecord {
            task_id,
            step_key: StepKey::new(format!("blob_{i}")).unwrap(),
            attempt_epoch: AttemptEpoch::new(1),
            schema_version: 1,
            kind: CheckpointKind::Step,
            payload_ref: PayloadRef::Blob {
                digest: digest.clone(),
                media_type: "application/octet-stream".into(),
                byte_len,
            },
            payload_digest: digest,
            request_digest: None,
            cost_nano_usd: NanoUsd::ZERO,
            created_at: now,
        };
        store.commit_checkpoint(&cp, now).await.unwrap();
        blob_us.push(t0.elapsed().as_micros() as u64);
    }

    // 4. SQLite WAL Reader/Writer Throughput
    let write_start = Instant::now();
    for i in 0..200 {
        let tid = TaskId::from_uuid(Uuid::new_v4());
        store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf_id,
                agent_id,
                agent_version: "1.0.0".into(),
                priority: "normal".into(),
                idempotency_key: IdempotencyKey::new(format!("wbench-{i}")).unwrap(),
                request_digest: ContentDigest::new("b".repeat(64)).unwrap(),
                input_json: json!({}),
                requested_caps: CapabilitySet::new(),
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: Vec::new(),
                now,
            })
            .await
            .unwrap();
    }
    let write_ops_per_sec = 200.0 / write_start.elapsed().as_secs_f64();

    let read_start = Instant::now();
    let mut r_handles = Vec::new();
    for _ in 0..4 {
        let s = store.clone();
        r_handles.push(tokio::spawn(async move {
            for _ in 0..250 {
                let _ = s.get_task(task_id).await.unwrap();
            }
        }));
    }
    for h in r_handles {
        h.await.unwrap();
    }
    let read_ops_per_sec_4_readers = 1000.0 / read_start.elapsed().as_secs_f64();

    // 5. Real OS Worker Crash Recovery Time (5 iterations)
    let worker_bin = find_mock_worker_bin();
    let sup_tmp = TempDir::new().unwrap();
    let sup_store = Arc::new(
        SqliteStore::connect(&sup_tmp.path().join("sup.db"), true)
            .await
            .unwrap(),
    );
    sup_store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "rec-bench".into(),
            runtime: "mock".into(),
            entrypoint: "rec".into(),
            capability_ceiling: CapabilitySet::new(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    sup_store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let mut sup_cfg = SupervisorConfig::new(
        worker_bin,
        default_ipc_address(sup_tmp.path(), Uuid::new_v4()),
    );
    sup_cfg.tick_interval = Duration::from_millis(10);
    let sup = Arc::new(Supervisor::new(sup_store.clone(), sup_cfg));
    let shut = CancellationToken::new();
    let sup_shut = shut.clone();
    let sup_task = tokio::spawn(async move {
        let _ = sup.run(sup_shut).await;
    });

    let mut rec_us = Vec::with_capacity(5);
    for i in 0..5 {
        let tid = TaskId::from_uuid(Uuid::new_v4());
        sup_store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf_id,
                agent_id,
                agent_version: "1.0.0".into(),
                priority: "normal".into(),
                idempotency_key: IdempotencyKey::new(format!("rec-bench-{i}")).unwrap(),
                request_digest: ContentDigest::new("c".repeat(64)).unwrap(),
                input_json: json!({"behavior": "checkpoint_then_crash"}),
                requested_caps: CapabilitySet::new(),
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: Vec::new(),
                now,
            })
            .await
            .unwrap();
        sup_store
            .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
            .await
            .unwrap();
        let t0 = Instant::now();
        loop {
            let st = sup_store.get_task(tid).await.unwrap().unwrap();
            if st.record.state == TaskState::Completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        rec_us.push(t0.elapsed().as_micros() as u64);
    }
    shut.cancel();
    let _ = sup_task.await;

    let report = RustBenchmarkReport {
        sqlite_version,
        sqlite_synchronous_mode: sync_mode.as_str().to_string(),
        gateway_overhead_p50_ms: ((gw_stats.p50_ms - direct_stats.p50_ms) * 1000.0).round()
            / 1000.0,
        gateway_overhead_p95_ms: ((gw_stats.p95_ms - direct_stats.p95_ms) * 1000.0).round()
            / 1000.0,
        direct_mock_llm: direct_stats,
        gateway_mediated_llm: gw_stats,
        sqlite_write_ops_per_sec: (write_ops_per_sec * 10.0).round() / 10.0,
        sqlite_read_ops_per_sec_4_readers: (read_ops_per_sec_4_readers * 10.0).round() / 10.0,
        checkpoint_inline_commit: summarize_us(inline_us),
        checkpoint_32k_artifact_commit: summarize_us(blob_us),
        worker_crash_recovery: summarize_us(rec_us),
    };

    std::fs::create_dir_all("target").unwrap();
    let json_out = serde_json::to_string_pretty(&report).unwrap();
    std::fs::write("target/rust_benchmark_report.json", &json_out).unwrap();
    println!("{json_out}");
}
