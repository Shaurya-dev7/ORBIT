//! Integrated Phase 3 Swarm Stress & Balance Benchmark (`BENCH-01`, Step 3.5).
//!
//! Spawns a single release `orbitd` daemon with warm multiplexed worker pools and runs
//! 125 mixed-priority tasks across 4 concurrent workflows alongside 20 concurrent CAS
//! blackboard writers and a rate-capped local Mock LLM Chaos Server ($0 API cost).
//!
//! Run with:
//! `cargo run --release -p orbit-api --example orbit_swarm_bench`

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, BudgetLimits, Capability, GrantId, IdempotencyKey, StateAcl, StateScope, TaskId,
    TaskState, WildcardPolicy, WorkflowId,
};
use orbit_protocol::{
    CapabilityGrantDto, ConflictPolicy, DagFailurePolicy, DagNodeSpec, HealthResponse,
    ListWorkersResponse, MetricsSnapshotResponse, PublishTopicRequest, PutStateRequest,
    ReceiveMailboxRequest, RegisterAgentRequest, StateEntryResponse, SubmitDagRequest,
    SubmitDagResponse, SubmitTaskRequest, SubscribeTopicRequest, TaskPriority, TaskResponse,
};
use serde::Serialize;
use serde_json::{json, Value};
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Clone)]
struct ChaosMockState {
    window_limit: u64,
    window: Duration,
    timestamps: Arc<Mutex<Vec<Instant>>>,
    calls_total: Arc<AtomicU64>,
    calls_429: Arc<AtomicU64>,
}

async fn mock_llm_chat(
    State(st): State<ChaosMockState>,
    Json(_body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    st.calls_total.fetch_add(1, Ordering::Relaxed);
    let now = Instant::now();
    {
        let mut ts = st.timestamps.lock().await;
        ts.retain(|&t| now.duration_since(t) < st.window);
        if (ts.len() as u64) >= st.window_limit {
            st.calls_429.fetch_add(1, Ordering::Relaxed);
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error": {"message": "upstream RPM ceiling exceeded"}})),
            );
        }
        ts.push(now);
    }
    (
        StatusCode::OK,
        Json(json!({
            "id": format!("chatcmpl-{}", Uuid::new_v4()),
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": "swarm ok" } }],
            "usage": { "prompt_tokens": 200, "completion_tokens": 100 }
        })),
    )
}

#[derive(Serialize)]
struct LatencySummary {
    samples: usize,
    p50_ms: f64,
    p95_ms: f64,
    mean_ms: f64,
}

#[derive(Serialize)]
struct SwarmBenchmarkReport {
    total_tasks_submitted: usize,
    workflow_a_low_flood_completed: usize,
    workflow_b_priority_completed: usize,
    workflow_c_dag_and_coord_completed: usize,
    workflow_d_budget_race_completed: usize,
    workflow_d_budget_stopped: usize,
    unexpected_failures: usize,
    upstream_llm_calls: u64,
    upstream_429_errors: u64,
    fleet_budget_cap_nano_usd: u64,
    measured_cost_nano_usd: u64,
    budget_overshoot_nano_usd: u64,
    cas_target_increments: u64,
    cas_final_count: u64,
    cas_final_version: u64,
    cas_conflicts_caught: u64,
    silent_cas_clobbers: u64,
    critical_high_e2e: LatencySummary,
    low_flood_e2e: LatencySummary,
    throughput_tasks_per_sec: f64,
    wall_time_sec: f64,
    orbitd_rss_mb: f64,
    workers_rss_mb: f64,
    total_rss_mb: f64,
    active_warm_workers_observed: usize,
    sqlite_version: String,
}

fn summarize_ms(mut vals: Vec<f64>) -> LatencySummary {
    if vals.is_empty() {
        return LatencySummary {
            samples: 0,
            p50_ms: 0.0,
            p95_ms: 0.0,
            mean_ms: 0.0,
        };
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let n = vals.len();
    let p50 = vals[n / 2];
    let p95_idx = ((n as f64) * 0.95).ceil() as usize;
    let p95 = vals[p95_idx.saturating_sub(1).min(n - 1)];
    let mean = vals.iter().sum::<f64>() / (n as f64);
    LatencySummary {
        samples: n,
        p50_ms: (p50 * 100.0).round() / 100.0,
        p95_ms: (p95 * 100.0).round() / 100.0,
        mean_ms: (mean * 100.0).round() / 100.0,
    }
}

fn find_release_bin(name: &str) -> PathBuf {
    let fname = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    if let Ok(mut exe) = std::env::current_exe() {
        // target/release/examples/orbit_swarm_bench -> target/release/
        exe.pop();
        exe.pop();
        let candidate = exe.join(&fname);
        if candidate.exists() {
            return candidate;
        }
    }
    let repo_candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join(&fname);
    if repo_candidate.exists() {
        return repo_candidate;
    }
    panic!(
        "release binary '{fname}' not found — run `cargo build --release --bin orbitd --bin orbit_mock_worker` first"
    );
}

fn free_tcp_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn measure_process_rss_mb(pid: u32) -> f64 {
    #[cfg(windows)]
    {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {pid} -ErrorAction SilentlyContinue).WorkingSet64"),
            ])
            .output();
        if let Ok(o) = out {
            let txt = String::from_utf8_lossy(&o.stdout);
            if let Ok(bytes) = txt.trim().parse::<u64>() {
                return ((bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
            }
        }
        0.0
    }
    #[cfg(unix)]
    {
        if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    if let Some(kb_str) = rest.split_whitespace().next() {
                        if let Ok(kb) = kb_str.parse::<u64>() {
                            return ((kb as f64 / 1024.0) * 100.0).round() / 100.0;
                        }
                    }
                }
            }
        }
        0.0
    }
}

async fn poll_task_done(
    http: &reqwest::Client,
    base: &str,
    task_id: TaskId,
    submitted_at: Instant,
    timeout: Duration,
) -> (TaskResponse, f64) {
    let dl = Instant::now() + timeout;
    loop {
        let dto: TaskResponse = http
            .get(format!("{base}/v1/tasks/{task_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if matches!(
            dto.state,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        ) {
            return (dto, submitted_at.elapsed().as_secs_f64() * 1000.0);
        }
        assert!(
            Instant::now() < dl,
            "timed out waiting for task {task_id} (state={:?})",
            dto.state
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::main]
async fn main() {
    let orbitd_bin = find_release_bin("orbitd");
    let worker_bin = find_release_bin("orbit_mock_worker");

    // 1. Start local Rate-Capped Mock LLM Chaos Server
    let mock_state = ChaosMockState {
        window_limit: 900,
        window: Duration::from_secs(60),
        timestamps: Arc::new(Mutex::new(Vec::new())),
        calls_total: Arc::new(AtomicU64::new(0)),
        calls_429: Arc::new(AtomicU64::new(0)),
    };
    let mock_app = Router::new()
        .route("/chat/completions", post(mock_llm_chat))
        .route("/v1/chat/completions", post(mock_llm_chat))
        .with_state(mock_state.clone());
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });

    // 2. Spawn single release `orbitd` instance with tight Fleet budget headroom for D
    //    Stage A+B+C uses 45 LLM calls (~4.05M nano-USD), Fleet cap = 4.95M nano-USD (~55 calls),
    //    so Workflow D's 20 concurrent LLM calls hit the fleet ceiling cleanly with 0 overshoot.
    let fleet_cap_nano_usd: u64 = 4_950_000;
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let log_path = tmp.path().join("orbitd_swarm.log");
    let log_file = std::fs::File::create(&log_path).unwrap();
    let port = free_tcp_port();
    let base = format!("http://127.0.0.1:{port}");

    let mut orbitd = Command::new(&orbitd_bin)
        .env("ORBIT_BIND_ADDR", format!("127.0.0.1:{port}"))
        .env("ORBIT_DATA_DIR", &data_dir)
        .env("ORBIT_WORKER_BIN", &worker_bin)
        .env("ORBIT_MAX_CONCURRENCY", "16")
        .env("ORBIT_WARM_MAX_CONCURRENT", "8")
        .env("ORBIT_MAX_WORKFLOW_CONCURRENCY", "8")
        .env("ORBIT_MAX_QUEUE_DEPTH", "1000")
        .env("ORBIT_LLM_UPSTREAM_URL", format!("http://{mock_addr}"))
        .env("ORBIT_LLM_RPM", "720")
        .env("ORBIT_LLM_TPM", "5000000")
        .env(
            "ORBIT_FLEET_BUDGET_NANO_USD",
            fleet_cap_nano_usd.to_string(),
        )
        .stdout(Stdio::from(log_file.try_clone().unwrap()))
        .stderr(Stdio::from(log_file))
        .spawn()
        .expect("spawn release orbitd");

    let orbitd_pid = orbitd.id();
    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(32)
        .build()
        .unwrap();

    // Wait for health
    let start_dl = Instant::now() + Duration::from_secs(15);
    let sqlite_version = loop {
        if let Ok(resp) = http.get(format!("{base}/v1/health")).send().await {
            if resp.status().is_success() {
                let h: HealthResponse = resp.json().await.unwrap();
                if h.status == "ok" {
                    break h.sqlite_version;
                }
            }
        }
        assert!(Instant::now() < start_dl, "orbitd failed to boot cleanly");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let llm_cap = Capability::llm("gpt-4o-mini", WildcardPolicy::Deny).unwrap();
    let sr_cap = Capability::state_read("workflow.*", WildcardPolicy::Deny).unwrap();
    let sw_cap = Capability::state_write("workflow.*", WildcardPolicy::Deny).unwrap();

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let reg = RegisterAgentRequest {
        agent_id,
        version: "1.0.0".into(),
        name: "swarm-bench-agent".into(),
        runtime: "mock".into(),
        entrypoint: "orbit_mock_worker".into(),
        capability_ceiling: vec![
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: llm_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: sr_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: sw_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
        ],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: String::new(),
        skills: Vec::new(),
        input_schema: None,
        output_schema: None,
    };
    let reg_res = http
        .post(format!("{base}/v1/agents"))
        .json(&reg)
        .send()
        .await
        .unwrap();
    assert_eq!(reg_res.status(), StatusCode::CREATED);

    let wf_a = WorkflowId::from_uuid(Uuid::new_v4());
    let wf_b = WorkflowId::from_uuid(Uuid::new_v4());
    let wf_c = WorkflowId::from_uuid(Uuid::new_v4());
    let wf_d = WorkflowId::from_uuid(Uuid::new_v4());

    let swarm_start = Instant::now();

    // Workflow A: 60 Low-priority flood tasks saturating workers
    let mut low_waiters = Vec::with_capacity(60);
    for i in 0..60 {
        let submitted_at = Instant::now();
        let req = SubmitTaskRequest {
            workflow_id: wf_a,
            agent_id,
            agent_version: "1.0.0".into(),
            idempotency_key: IdempotencyKey::new(format!("wf-a-{i}")).unwrap(),
            priority: TaskPriority::Low,
            input: json!({"behavior": "sleep_then_succeed", "sleep_ms": 50}),
            requested_capabilities: vec![],
            budget_override: None,
            deadline_at: None,
            required_tags: vec![],
            supervision_policy: None,
            auto_steer_topics: Vec::new(),
            worker_card_id: None,
            expected_card_digest: None,
        };
        let created: TaskResponse = http
            .post(format!("{base}/v1/tasks"))
            .json(&req)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let c = http.clone();
        let b = base.clone();
        low_waiters.push(tokio::spawn(async move {
            poll_task_done(
                &c,
                &b,
                created.task_id,
                submitted_at,
                Duration::from_secs(30),
            )
            .await
        }));
    }

    // Brief stagger so Low tasks queue behind Workflow A cap, then blast Critical/High Workflow B
    tokio::time::sleep(Duration::from_millis(25)).await;
    let mut crit_waiters = Vec::with_capacity(20);
    for i in 0..20 {
        let prio = if i < 10 {
            TaskPriority::Critical
        } else {
            TaskPriority::High
        };
        let submitted_at = Instant::now();
        let req = SubmitTaskRequest {
            workflow_id: wf_b,
            agent_id,
            agent_version: "1.0.0".into(),
            idempotency_key: IdempotencyKey::new(format!("wf-b-{i}")).unwrap(),
            priority: prio,
            input: json!({
                "behavior": "swarm_llm",
                "sleep_ms": 10,
                "priority": if i < 10 { "critical" } else { "high" },
                "prompt": format!("wf-b-critical-{i}")
            }),
            requested_capabilities: vec![CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: llm_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            }],
            budget_override: None,
            deadline_at: None,
            required_tags: vec![],
            supervision_policy: None,
            auto_steer_topics: Vec::new(),
            worker_card_id: None,
            expected_card_digest: None,
        };
        let created: TaskResponse = http
            .post(format!("{base}/v1/tasks"))
            .json(&req)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let c = http.clone();
        let b = base.clone();
        crit_waiters.push(tokio::spawn(async move {
            poll_task_done(
                &c,
                &b,
                created.task_id,
                submitted_at,
                Duration::from_secs(30),
            )
            .await
        }));
    }

    // Workflow C: 25-node Fan-Out / Fan-In DAG (23 parallel LLM workers + root + aggregator)
    let mut dag_nodes = vec![DagNodeSpec {
        node_key: "c_root".into(),
        agent_id,
        agent_version: "1.0.0".into(),
        priority: TaskPriority::High,
        input: json!({"behavior": "swarm_llm", "prompt": "wf-c-root"}),
        depends_on: vec![],
        requested_capabilities: vec![CapabilityGrantDto {
            grant_id: GrantId::from_uuid(Uuid::new_v4()),
            capability: llm_cap.clone(),
            expires_at: exp,
            bound_params: std::collections::BTreeMap::new(),
        }],
        budget_override: None,
        deadline_at: None,
        required_tags: vec![],
        auto_inject_parent_context: true,
    }];
    let mut fan_keys = Vec::with_capacity(23);
    for i in 0..23 {
        let key = format!("c_worker_{i}");
        dag_nodes.push(DagNodeSpec {
            node_key: key.clone(),
            agent_id,
            agent_version: "1.0.0".into(),
            priority: TaskPriority::Normal,
            input: json!({"behavior": "swarm_llm", "prompt": format!("wf-c-leaf-{i}")}),
            depends_on: vec!["c_root".into()],
            requested_capabilities: vec![CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: llm_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            }],
            budget_override: None,
            deadline_at: None,
            required_tags: vec![],
            auto_inject_parent_context: true,
        });
        fan_keys.push(key);
    }
    dag_nodes.push(DagNodeSpec {
        node_key: "c_agg".into(),
        agent_id,
        agent_version: "1.0.0".into(),
        priority: TaskPriority::High,
        input: json!({"behavior": "swarm_llm", "prompt": "wf-c-agg"}),
        depends_on: fan_keys,
        requested_capabilities: vec![
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: llm_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: sr_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: sw_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
        ],
        budget_override: None,
        deadline_at: None,
        required_tags: vec![],
        auto_inject_parent_context: true,
    });
    let dag_res: SubmitDagResponse = http
        .post(format!("{base}/v1/workflows/dag"))
        .json(&SubmitDagRequest {
            workflow_id: wf_c,
            failure_policy: DagFailurePolicy::FailFast,
            supervision_policy: None,
            nodes: dag_nodes,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Concurrent Blackboard CAS race + Mailbox pub-sub coordination tied to an active running task
    // First register/wait for c_root or spin a quick sleep task in wf_c so CAS writers have valid Running task context
    let cas_host_task: TaskResponse = http
        .post(format!("{base}/v1/tasks"))
        .json(&SubmitTaskRequest {
            workflow_id: wf_c,
            agent_id,
            agent_version: "1.0.0".into(),
            idempotency_key: IdempotencyKey::new("wf-c-cas-host").unwrap(),
            priority: TaskPriority::High,
            input: json!({"behavior": "sleep_then_succeed", "sleep_ms": 2500}),
            requested_capabilities: vec![
                CapabilityGrantDto {
                    grant_id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: sr_cap,
                    expires_at: exp,
                    bound_params: std::collections::BTreeMap::new(),
                },
                CapabilityGrantDto {
                    grant_id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: sw_cap,
                    expires_at: exp,
                    bound_params: std::collections::BTreeMap::new(),
                },
            ],
            budget_override: None,
            deadline_at: None,
            required_tags: vec![],
            supervision_policy: None,
            auto_steer_topics: Vec::new(),
            worker_card_id: None,
            expected_card_digest: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Wait until cas_host_task enters Running before concurrent CAS + mailbox burst
    loop {
        let cur: TaskResponse = http
            .get(format!("{base}/v1/tasks/{}", cas_host_task.task_id))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if cur.state == TaskState::Running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let cas_state_url = format!("{base}/v1/state/workflow/{wf_c}/swarm_counter");
    let host_tid_str = cas_host_task.task_id.to_string();
    let init_put = http
        .put(&cas_state_url)
        .header("X-Orbit-Task-Id", &host_tid_str)
        .header("X-Orbit-Attempt-Epoch", "1")
        .json(&PutStateRequest {
            value: json!({"count": 0}),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::RejectStale),
            acl: Some(StateAcl::default_for_scope(StateScope::Workflow, "swarm")),
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(init_put.status(), StatusCode::OK);

    // Exercise pub-sub mailbox roundtrip under swarm load
    let _ = http
        .post(format!("{base}/v1/topics/subscribe"))
        .json(&SubscribeTopicRequest {
            workflow_id: Some(wf_c),
            topic: "swarm.coord".into(),
            mailbox_id: "coord-inbox".into(),
        })
        .send()
        .await
        .unwrap();
    let pub_r = http
        .post(format!("{base}/v1/topics/publish"))
        .header("X-Orbit-Task-Id", &host_tid_str)
        .header("X-Orbit-Attempt-Epoch", "1")
        .json(&PublishTopicRequest {
            topic: "swarm.coord".into(),
            message_type: "coord.ready".into(),
            schema_version: 1,
            payload: json!({"batch": 1}),
            payload_schema: None,
            max_deliveries: Some(3),
            ttl_seconds: Some(60),
            auto_steer_siblings: false,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(pub_r.status(), StatusCode::OK);
    let recv_r = http
        .post(format!("{base}/v1/mailboxes/coord-inbox/receive"))
        .header("X-Orbit-Task-Id", &host_tid_str)
        .header("X-Orbit-Attempt-Epoch", "1")
        .json(&ReceiveMailboxRequest {
            workflow_id: Some(wf_c),
            limit: 10,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(recv_r.status(), StatusCode::OK);

    // 20 concurrent CAS incrementers racing on `swarm_counter`
    let cas_target: u64 = 20;
    let cas_conflicts = Arc::new(AtomicU64::new(0));
    let cas_barrier = Arc::new(tokio::sync::Barrier::new(cas_target as usize));
    let mut cas_handles = Vec::with_capacity(cas_target as usize);
    for _ in 0..cas_target {
        let c = http.clone();
        let url = cas_state_url.clone();
        let tid = host_tid_str.clone();
        let conflicts = Arc::clone(&cas_conflicts);
        let b = Arc::clone(&cas_barrier);
        cas_handles.push(tokio::spawn(async move {
            b.wait().await;
            loop {
                let cur: StateEntryResponse =
                    c.get(&url).send().await.unwrap().json().await.unwrap();
                let next_count = cur.value["count"].as_u64().unwrap() + 1;
                let resp = c
                    .put(&url)
                    .header("X-Orbit-Task-Id", &tid)
                    .header("X-Orbit-Attempt-Epoch", "1")
                    .json(&PutStateRequest {
                        value: json!({"count": next_count}),
                        expected_version: cur.version,
                        conflict_policy: Some(ConflictPolicy::RejectStale),
                        acl: None,
                        base_value: None,
                        ttl_seconds: None,
                        summary: None,
                        tags: vec![],
                        embedding: None,
                        embedding_model: None,
                    })
                    .send()
                    .await
                    .unwrap();
                if resp.status().is_success() {
                    break;
                }
                if resp.status() == StatusCode::CONFLICT {
                    conflicts.fetch_add(1, Ordering::Relaxed);
                } else {
                    let st = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    panic!("unexpected CAS PUT status {st}: {body}");
                }
            }
        }));
    }
    for h in cas_handles {
        h.await.unwrap();
    }
    let cas_final: StateEntryResponse = http
        .get(&cas_state_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let cas_final_count = cas_final.value["count"].as_u64().unwrap();
    let cas_final_version = cas_final.version;
    let silent_clobbers = cas_target.saturating_sub(cas_final_count);

    // Wait for Workflows A, B, and C before launching Workflow D fleet budget cap race
    let mut low_e2e = Vec::with_capacity(60);
    let mut low_completed = 0usize;
    let mut unexpected_failures = 0usize;
    for h in low_waiters {
        let (dto, ms) = h.await.unwrap();
        if dto.state == TaskState::Completed {
            low_completed += 1;
            low_e2e.push(ms);
        } else {
            unexpected_failures += 1;
        }
    }

    let mut crit_e2e = Vec::with_capacity(20);
    let mut crit_completed = 0usize;
    for h in crit_waiters {
        let (dto, ms) = h.await.unwrap();
        if dto.state == TaskState::Completed {
            crit_completed += 1;
            crit_e2e.push(ms);
        } else {
            unexpected_failures += 1;
        }
    }

    let mut wf_c_completed = 0usize;
    for tid in dag_res.task_ids_by_node.values() {
        let (dto, _) =
            poll_task_done(&http, &base, *tid, swarm_start, Duration::from_secs(30)).await;
        if dto.state == TaskState::Completed {
            wf_c_completed += 1;
        } else {
            unexpected_failures += 1;
        }
    }
    let (host_done, _) = poll_task_done(
        &http,
        &base,
        cas_host_task.task_id,
        swarm_start,
        Duration::from_secs(30),
    )
    .await;
    assert_eq!(host_done.state, TaskState::Completed);

    // Workflow D: 20 concurrent LLM tasks racing against remaining Fleet budget ceiling
    let mut wf_d_waiters = Vec::with_capacity(20);
    for i in 0..20 {
        let submitted_at = Instant::now();
        let req = SubmitTaskRequest {
            workflow_id: wf_d,
            agent_id,
            agent_version: "1.0.0".into(),
            idempotency_key: IdempotencyKey::new(format!("wf-d-{i}")).unwrap(),
            priority: TaskPriority::Normal,
            input: json!({"behavior": "swarm_llm", "prompt": format!("wf-d-budget-{i}")}),
            requested_capabilities: vec![CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: llm_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            }],
            budget_override: None,
            deadline_at: None,
            required_tags: vec![],
            supervision_policy: None,
            auto_steer_topics: Vec::new(),
            worker_card_id: None,
            expected_card_digest: None,
        };
        let created: TaskResponse = http
            .post(format!("{base}/v1/tasks"))
            .json(&req)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let c = http.clone();
        let b = base.clone();
        wf_d_waiters.push(tokio::spawn(async move {
            poll_task_done(
                &c,
                &b,
                created.task_id,
                submitted_at,
                Duration::from_secs(30),
            )
            .await
        }));
    }

    let mut wf_d_completed = 0usize;
    let mut wf_d_budget_stopped = 0usize;
    for h in wf_d_waiters {
        let (dto, _) = h.await.unwrap();
        if dto.state == TaskState::Completed {
            wf_d_completed += 1;
        } else {
            // Check events for BUDGET_EXCEEDED / TaskFailed due to budget cap
            let ev_txt = http
                .get(format!("{base}/v1/executions/{}/events", dto.task_id))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            if ev_txt.contains("BUDGET_EXCEEDED") || ev_txt.contains("budget_exceeded") {
                wf_d_budget_stopped += 1;
            } else {
                unexpected_failures += 1;
            }
        }
    }

    let wall_time_sec = swarm_start.elapsed().as_secs_f64();

    // Sample live metrics and RSS memory BEFORE tearing down orbitd
    let metrics: MetricsSnapshotResponse = http
        .get(format!("{base}/v1/metrics"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let workers_list: ListWorkersResponse = http
        .get(format!("{base}/v1/workers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let orbitd_rss_mb = measure_process_rss_mb(orbitd_pid);
    let mut seen_pids = HashSet::new();
    let mut workers_rss_mb = 0.0f64;
    let mut healthy_workers = 0usize;
    for w in &workers_list.workers {
        if w.status == orbit_protocol::WorkerStatus::Healthy {
            healthy_workers += 1;
            if seen_pids.insert(w.pid) {
                workers_rss_mb += measure_process_rss_mb(w.pid);
            }
        }
    }
    let total_rss_mb = ((orbitd_rss_mb + workers_rss_mb) * 100.0).round() / 100.0;

    let _ = orbitd.kill();
    let _ = orbitd.wait();

    let total_tasks_submitted = 60 + 20 + 25 + 1 + 20;
    let overshoot = metrics
        .measured_cost_nano_usd
        .saturating_sub(fleet_cap_nano_usd);

    let report = SwarmBenchmarkReport {
        total_tasks_submitted,
        workflow_a_low_flood_completed: low_completed,
        workflow_b_priority_completed: crit_completed,
        workflow_c_dag_and_coord_completed: wf_c_completed + 1,
        workflow_d_budget_race_completed: wf_d_completed,
        workflow_d_budget_stopped: wf_d_budget_stopped,
        unexpected_failures,
        upstream_llm_calls: mock_state.calls_total.load(Ordering::Relaxed),
        upstream_429_errors: mock_state.calls_429.load(Ordering::Relaxed),
        fleet_budget_cap_nano_usd: fleet_cap_nano_usd,
        measured_cost_nano_usd: metrics.measured_cost_nano_usd,
        budget_overshoot_nano_usd: overshoot,
        cas_target_increments: cas_target,
        cas_final_count,
        cas_final_version,
        cas_conflicts_caught: cas_conflicts.load(Ordering::Relaxed),
        silent_cas_clobbers: silent_clobbers,
        critical_high_e2e: summarize_ms(crit_e2e),
        low_flood_e2e: summarize_ms(low_e2e),
        throughput_tasks_per_sec: ((total_tasks_submitted as f64 / wall_time_sec) * 100.0).round()
            / 100.0,
        wall_time_sec: (wall_time_sec * 1000.0).round() / 1000.0,
        orbitd_rss_mb,
        workers_rss_mb: (workers_rss_mb * 100.0).round() / 100.0,
        total_rss_mb,
        active_warm_workers_observed: healthy_workers,
        sqlite_version,
    };

    std::fs::create_dir_all("target").unwrap();
    let json_out = serde_json::to_string_pretty(&report).unwrap();
    std::fs::write("target/phase3_swarm_benchmark.json", &json_out).unwrap();
    println!("{json_out}");

    assert_eq!(
        report.unexpected_failures, 0,
        "unexpected failures occurred"
    );
    assert_eq!(report.upstream_429_errors, 0, "upstream 429 occurred");
    assert_eq!(
        report.budget_overshoot_nano_usd, 0,
        "fleet budget overshot!"
    );
    assert_eq!(report.silent_cas_clobbers, 0, "CAS clobber detected");
    assert_eq!(report.cas_final_count, cas_target);
    assert!(
        report.workflow_d_budget_stopped > 0,
        "expected tight fleet cap to halt excess Workflow D tasks"
    );
    assert!(
        report.critical_high_e2e.p95_ms < report.low_flood_e2e.p95_ms,
        "expected Critical/High p95 ({}) < Low flood p95 ({})",
        report.critical_high_e2e.p95_ms,
        report.low_flood_e2e.p95_ms
    );
    assert!(
        report.total_rss_mb <= 1536.0,
        "RSS exceeded 1.5 GB target: {} MB",
        report.total_rss_mb
    );
}
