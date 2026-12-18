//! Scripted Rust mock worker binary speaking `orbit-protocol::ipc_v1`
//! over Cross-Platform Local IPC (Windows named pipes / Unix domain sockets).

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use orbit_core::{
    AttemptEpoch, Capability, CheckpointKind, ContentDigest, EffectId, IdempotencyKey, NanoUsd,
    PayloadRef, StepKey, TaskId, WildcardPolicy,
};
use orbit_protocol::ipc_v1::{IpcEnvelope, IpcMessage, PROTOCOL_VERSION};
use orbit_worker::{connect_ipc, read_frame, write_frame};
use time::OffsetDateTime;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, Mutex};
use uuid::Uuid;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let warm = args.iter().any(|a| a == "--warm");
    let max_concurrent: u32 = args
        .windows(2)
        .find(|w| w[0] == "--max-concurrent")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(if warm { 8 } else { 1 });
    let tags: Vec<String> = args
        .windows(2)
        .find(|w| w[0] == "--tags")
        .map(|w| w[1].as_str())
        .or_else(|| {
            std::env::var("ORBIT_WORKER_TAGS")
                .ok()
                .as_deref()
                .map(|_| "")
                .and(None)
        })
        .map(|s| {
            s.split(',')
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_else(|| {
            std::env::var("ORBIT_WORKER_TAGS")
                .ok()
                .map(|s| {
                    s.split(',')
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        });

    let ipc_addr = std::env::var("ORBIT_IPC_ADDR").expect("ORBIT_IPC_ADDR");
    let worker_id = Uuid::from_str(&std::env::var("ORBIT_WORKER_ID").expect("ORBIT_WORKER_ID"))
        .expect("valid ORBIT_WORKER_ID");

    if warm {
        run_warm(ipc_addr, worker_id, max_concurrent, tags).await;
    } else {
        run_cold(ipc_addr, worker_id, tags).await;
    }
}

async fn run_cold(ipc_addr: String, worker_id: Uuid, tags: Vec<String>) {
    let mut stream = connect_ipc(&ipc_addr).await.expect("connect ipc");

    // 1. Register worker
    let reg_env = IpcEnvelope {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: Uuid::new_v4(),
        correlation_id: Uuid::new_v4(),
        task_id: None,
        attempt_epoch: None,
        traceparent: None,
        sent_at: OffsetDateTime::now_utc(),
        payload: IpcMessage::WorkerRegister {
            worker_id,
            runtime: "rust-mock".to_string(),
            pid: std::process::id(),
            capabilities: vec![],
            max_concurrent_tasks: 1,
            capabilities_tags: tags,
        },
    };
    write_frame(&mut stream, &reg_env)
        .await
        .expect("send register");
    let _ack = read_frame(&mut stream).await.expect("read register ack");

    // 2. Receive TaskDispatch
    let dispatch = read_frame(&mut stream).await.expect("read dispatch");
    let (task_id, attempt_epoch, input) = match dispatch.payload {
        IpcMessage::TaskDispatch {
            task_id,
            attempt_epoch,
            input,
            ..
        } => (task_id, attempt_epoch, input),
        other => panic!("expected TaskDispatch, got {other:?}"),
    };

    let behavior = input
        .get("behavior")
        .and_then(|v| v.as_str())
        .unwrap_or("succeed");

    match behavior {
        "assert_no_secret_env" => {
            if std::env::var("OPENAI_API_KEY").is_ok()
                || std::env::var("ANTHROPIC_API_KEY").is_ok()
                || std::env::var("GEMINI_API_KEY").is_ok()
            {
                let fail = make_env(
                    task_id,
                    attempt_epoch,
                    IpcMessage::TaskFail {
                        code: "SECRET_LEAKED".into(),
                        message: "provider API key leaked into worker env".into(),
                        retryable: false,
                    },
                );
                write_frame(&mut stream, &fail).await.unwrap();
                let _ = read_frame(&mut stream).await;
                std::process::exit(1);
            }
            send_complete(
                &mut stream,
                task_id,
                attempt_epoch,
                serde_json::json!({"scrubbed": true}),
            )
            .await;
        }
        "checkpoint_then_crash" => {
            if attempt_epoch == AttemptEpoch::new(1) {
                commit_step(&mut stream, task_id, attempt_epoch, "step_1", "partial-1").await;
                std::process::exit(42);
            } else {
                commit_step(&mut stream, task_id, attempt_epoch, "step_2", "final-2").await;
                send_complete(
                    &mut stream,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"recovered": true, "epoch": attempt_epoch.as_u64()}),
                )
                .await;
            }
        }
        "checkpoint_then_hang" => {
            commit_step(&mut stream, task_id, attempt_epoch, "step_1", "hanging").await;
            // Wait for TaskCancel
            while let Ok(msg) = read_frame(&mut stream).await {
                if matches!(msg.payload, IpcMessage::TaskCancel { .. }) {
                    std::process::exit(0);
                }
            }
        }
        "effect_in_flight_then_crash" => {
            if attempt_epoch == AttemptEpoch::new(1) {
                let eff_id = EffectId::from_uuid(Uuid::new_v4());
                let eff_env = make_env(
                    task_id,
                    attempt_epoch,
                    IpcMessage::EffectBegin {
                        effect_id: eff_id,
                        capability: Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny)
                            .unwrap(),
                        idempotency_key: IdempotencyKey::new(format!("eff-{task_id}")).unwrap(),
                        request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
                    },
                );
                write_frame(&mut stream, &eff_env).await.unwrap();
                let _ = read_frame(&mut stream).await.unwrap();
                // Crash mid-effect on epoch 1!
                std::process::exit(99);
            } else {
                send_complete(
                    &mut stream,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"effect_resumed": true}),
                )
                .await;
            }
        }
        "multi_crash" => {
            let crash_until = input
                .get("crash_until_epoch")
                .and_then(|v| v.as_u64())
                .unwrap_or(2);
            let step_name = format!("step_{}", attempt_epoch.as_u64());
            commit_step(&mut stream, task_id, attempt_epoch, &step_name, "partial").await;
            if attempt_epoch.as_u64() <= crash_until {
                std::process::exit(43);
            }
            send_complete(
                &mut stream,
                task_id,
                attempt_epoch,
                serde_json::json!({"multi_recovered": true, "epoch": attempt_epoch.as_u64()}),
            )
            .await;
        }
        "ipc_disconnect_mid_run" => {
            if attempt_epoch == AttemptEpoch::new(1) {
                commit_step(&mut stream, task_id, attempt_epoch, "step_1", "before-drop").await;
                drop(stream);
                std::process::exit(44);
            } else {
                send_complete(
                    &mut stream,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"reconnected": true, "epoch": attempt_epoch.as_u64()}),
                )
                .await;
            }
        }
        "heartbeat_stall" => {
            if attempt_epoch == AttemptEpoch::new(1) {
                commit_step(&mut stream, task_id, attempt_epoch, "step_1", "stalled").await;
                // Stall indefinitely without heartbeats until supervisor kills us
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                }
            } else {
                send_complete(
                    &mut stream,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"unstalled": true, "epoch": attempt_epoch.as_u64()}),
                )
                .await;
            }
        }
        "fail" => {
            if let Some(ms) = input.get("sleep_ms").and_then(|v| v.as_u64()) {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            let fail = make_env(
                task_id,
                attempt_epoch,
                IpcMessage::TaskFail {
                    code: "MOCK_FAIL".into(),
                    message: input
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("mock worker forced failure")
                        .to_string(),
                    retryable: false,
                },
            );
            write_frame(&mut stream, &fail).await.unwrap();
            let _ = read_frame(&mut stream).await;
        }
        "fail_until_epoch" => {
            let fail_until = input
                .get("fail_until_epoch")
                .and_then(|v| v.as_u64())
                .unwrap_or(1);
            if attempt_epoch.as_u64() <= fail_until {
                let fail = make_env(
                    task_id,
                    attempt_epoch,
                    IpcMessage::TaskFail {
                        code: "TRANSIENT_FAIL".into(),
                        message: format!("failed on epoch {}", attempt_epoch.as_u64()),
                        retryable: true,
                    },
                );
                write_frame(&mut stream, &fail).await.unwrap();
                let _ = read_frame(&mut stream).await;
            } else {
                send_complete(
                    &mut stream,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"ok": true, "epoch": attempt_epoch.as_u64()}),
                )
                .await;
            }
        }
        "effect_in_flight_then_fail" => {
            let eff_id = EffectId::from_uuid(Uuid::new_v4());
            let eff_env = make_env(
                task_id,
                attempt_epoch,
                IpcMessage::EffectBegin {
                    effect_id: eff_id,
                    capability: Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny)
                        .unwrap(),
                    idempotency_key: IdempotencyKey::new(format!("eff-fail-{task_id}")).unwrap(),
                    request_digest: ContentDigest::new("b".repeat(64)).unwrap(),
                },
            );
            write_frame(&mut stream, &eff_env).await.unwrap();
            let _ = read_frame(&mut stream).await.unwrap();
            let fail = make_env(
                task_id,
                attempt_epoch,
                IpcMessage::TaskFail {
                    code: "MID_EFFECT_FAIL".into(),
                    message: "failed while effect was in flight".into(),
                    retryable: false,
                },
            );
            write_frame(&mut stream, &fail).await.unwrap();
            let _ = read_frame(&mut stream).await;
        }
        "swarm_llm" => {
            if let Some(ms) = input.get("sleep_ms").and_then(|v| v.as_u64()) {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            let prompt = input
                .get("prompt")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("swarm-task-{task_id}"));
            let prio = input
                .get("priority")
                .and_then(|v| v.as_str())
                .unwrap_or("normal");
            match call_local_llm_gateway(task_id, attempt_epoch, prio, &prompt).await {
                Ok((status, _body)) if status == 200 => {
                    send_complete(
                        &mut stream,
                        task_id,
                        attempt_epoch,
                        serde_json::json!({
                            "ok": true,
                            "llm_status": status,
                            "pid": std::process::id(),
                        }),
                    )
                    .await;
                }
                Ok((status, body)) => {
                    let is_budget = status == 402 || body.contains("BUDGET_EXCEEDED");
                    let code = if is_budget {
                        "BUDGET_EXCEEDED"
                    } else {
                        "LLM_ERROR"
                    };
                    let fail = make_env(
                        task_id,
                        attempt_epoch,
                        IpcMessage::TaskFail {
                            code: code.into(),
                            message: format!("gateway returned HTTP {status}: {body}"),
                            retryable: false,
                        },
                    );
                    write_frame(&mut stream, &fail).await.unwrap();
                    let _ = read_frame(&mut stream).await;
                }
                Err(err) => {
                    let fail = make_env(
                        task_id,
                        attempt_epoch,
                        IpcMessage::TaskFail {
                            code: "LLM_CONNECT_ERROR".into(),
                            message: err,
                            retryable: false,
                        },
                    );
                    write_frame(&mut stream, &fail).await.unwrap();
                    let _ = read_frame(&mut stream).await;
                }
            }
        }
        "sleep_then_succeed" => {
            let sleep_ms = input
                .get("sleep_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(120);
            tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
            send_complete(
                &mut stream,
                task_id,
                attempt_epoch,
                serde_json::json!({"ok": true}),
            )
            .await;
        }
        _ => {
            commit_step(&mut stream, task_id, attempt_epoch, "step_1", "done").await;
            send_complete(
                &mut stream,
                task_id,
                attempt_epoch,
                serde_json::json!({"ok": true}),
            )
            .await;
        }
    }
}

#[derive(Clone)]
struct MuxClient {
    tx: mpsc::Sender<IpcEnvelope>,
    pending: Arc<Mutex<HashMap<Uuid, oneshot::Sender<IpcEnvelope>>>>,
    worker_id: Uuid,
    tags: Vec<String>,
    stall_hb: Arc<std::sync::atomic::AtomicBool>,
}

impl MuxClient {
    async fn request(&self, mut env: IpcEnvelope) -> IpcEnvelope {
        let corr = Uuid::new_v4();
        env.correlation_id = corr;
        let (otx, orx) = oneshot::channel();
        self.pending.lock().await.insert(corr, otx);
        self.tx.send(env).await.expect("ipc send");
        orx.await.expect("ipc reply")
    }
}

async fn run_warm(ipc_addr: String, worker_id: Uuid, max_concurrent: u32, tags: Vec<String>) {
    let stream = connect_ipc(&ipc_addr).await.expect("connect ipc");
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (out_tx, mut out_rx) = mpsc::channel::<IpcEnvelope>(128);
    let pending: Arc<Mutex<HashMap<Uuid, oneshot::Sender<IpcEnvelope>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let cancels: Arc<Mutex<HashMap<TaskId, tokio::task::AbortHandle>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let stall_hb = Arc::new(std::sync::atomic::AtomicBool::new(false));

    tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if write_frame(&mut writer, &msg).await.is_err() {
                break;
            }
        }
    });

    let client = MuxClient {
        tx: out_tx.clone(),
        pending: Arc::clone(&pending),
        worker_id,
        tags: tags.clone(),
        stall_hb: Arc::clone(&stall_hb),
    };

    // Reader task demuxes Ack/Error replies and forwards TaskDispatch/Cancel/Shutdown
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<IpcEnvelope>(64);
    let pending_r = Arc::clone(&pending);
    tokio::spawn(async move {
        while let Ok(env) = read_frame(&mut reader).await {
            match env.payload {
                IpcMessage::Ack { .. } | IpcMessage::Error { .. } => {
                    if let Some(otx) = pending_r.lock().await.remove(&env.correlation_id) {
                        let _ = otx.send(env);
                    }
                }
                _ => {
                    if cmd_tx.send(env).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    // Register warm worker
    let reg_env = IpcEnvelope {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: Uuid::new_v4(),
        correlation_id: Uuid::new_v4(),
        task_id: None,
        attempt_epoch: None,
        traceparent: None,
        sent_at: OffsetDateTime::now_utc(),
        payload: IpcMessage::WorkerRegister {
            worker_id,
            runtime: "rust-mock".to_string(),
            pid: std::process::id(),
            capabilities: vec![],
            max_concurrent_tasks: max_concurrent,
            capabilities_tags: tags.clone(),
        },
    };
    let _ = client.request(reg_env).await;

    // Periodic heartbeat while alive
    let hb_client = client.clone();
    let hb_stall = Arc::clone(&stall_hb);
    let hb_cancels = Arc::clone(&cancels);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            tick.tick().await;
            if hb_stall.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }
            let active_tasks: Vec<TaskId> = hb_cancels.lock().await.keys().copied().collect();
            let hb = IpcEnvelope {
                protocol_version: PROTOCOL_VERSION.to_string(),
                request_id: Uuid::new_v4(),
                correlation_id: Uuid::new_v4(),
                task_id: None,
                attempt_epoch: None,
                traceparent: None,
                sent_at: OffsetDateTime::now_utc(),
                payload: IpcMessage::WorkerHeartbeat {
                    worker_id,
                    active_tasks,
                },
            };
            let _ = hb_client.tx.try_send(hb);
        }
    });

    while let Some(msg) = cmd_rx.recv().await {
        match msg.payload {
            IpcMessage::WorkerShutdown { .. } => break,
            IpcMessage::TaskCancel { task_id, .. } => {
                if let Some(abort) = cancels.lock().await.remove(&task_id) {
                    abort.abort();
                }
            }
            IpcMessage::TaskDispatch {
                task_id,
                attempt_epoch,
                input,
                dependency_outputs,
                ..
            } => {
                let c = client.clone();
                let cancels_t = Arc::clone(&cancels);
                let jh = tokio::spawn(async move {
                    run_warm_task(c, task_id, attempt_epoch, input, dependency_outputs).await;
                    cancels_t.lock().await.remove(&task_id);
                });
                cancels.lock().await.insert(task_id, jh.abort_handle());
            }
            _ => {}
        }
    }
}

async fn run_warm_task(
    client: MuxClient,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    input: serde_json::Value,
    dependency_outputs: serde_json::Value,
) {
    let behavior = input
        .get("behavior")
        .and_then(|v| v.as_str())
        .unwrap_or("succeed");

    match behavior {
        "assert_no_secret_env" => {
            if std::env::var("OPENAI_API_KEY").is_ok()
                || std::env::var("ANTHROPIC_API_KEY").is_ok()
                || std::env::var("GEMINI_API_KEY").is_ok()
            {
                let fail = make_env(
                    task_id,
                    attempt_epoch,
                    IpcMessage::TaskFail {
                        code: "SECRET_LEAKED".into(),
                        message: "provider API key leaked into worker env".into(),
                        retryable: false,
                    },
                );
                let _ = client.request(fail).await;
                std::process::exit(1);
            }
            warm_complete(
                &client,
                task_id,
                attempt_epoch,
                serde_json::json!({"scrubbed": true, "pid": std::process::id()}),
            )
            .await;
        }
        "checkpoint_then_crash" => {
            if attempt_epoch == AttemptEpoch::new(1) {
                warm_step(&client, task_id, attempt_epoch, "step_1", "partial-1").await;
                std::process::exit(42);
            } else {
                warm_step(&client, task_id, attempt_epoch, "step_2", "final-2").await;
                warm_complete(
                    &client,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"recovered": true, "epoch": attempt_epoch.as_u64()}),
                )
                .await;
            }
        }
        "checkpoint_then_hang" => {
            warm_step(&client, task_id, attempt_epoch, "step_1", "hanging").await;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            }
        }
        "effect_in_flight_then_crash" => {
            if attempt_epoch == AttemptEpoch::new(1) {
                let eff_id = EffectId::from_uuid(Uuid::new_v4());
                let eff_env = make_env(
                    task_id,
                    attempt_epoch,
                    IpcMessage::EffectBegin {
                        effect_id: eff_id,
                        capability: Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny)
                            .unwrap(),
                        idempotency_key: IdempotencyKey::new(format!("eff-{task_id}")).unwrap(),
                        request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
                    },
                );
                let _ = client.request(eff_env).await;
                std::process::exit(99);
            } else {
                warm_complete(
                    &client,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"effect_resumed": true}),
                )
                .await;
            }
        }
        "multi_crash" => {
            let crash_until = input
                .get("crash_until_epoch")
                .and_then(|v| v.as_u64())
                .unwrap_or(2);
            let step_name = format!("step_{}", attempt_epoch.as_u64());
            warm_step(&client, task_id, attempt_epoch, &step_name, "partial").await;
            if attempt_epoch.as_u64() <= crash_until {
                std::process::exit(43);
            }
            warm_complete(
                &client,
                task_id,
                attempt_epoch,
                serde_json::json!({"multi_recovered": true, "epoch": attempt_epoch.as_u64()}),
            )
            .await;
        }
        "ipc_disconnect_mid_run" => {
            if attempt_epoch == AttemptEpoch::new(1) {
                warm_step(&client, task_id, attempt_epoch, "step_1", "before-drop").await;
                std::process::exit(44);
            } else {
                warm_complete(
                    &client,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"reconnected": true, "epoch": attempt_epoch.as_u64()}),
                )
                .await;
            }
        }
        "heartbeat_stall" => {
            if attempt_epoch == AttemptEpoch::new(1) {
                warm_step(&client, task_id, attempt_epoch, "step_1", "stalled").await;
                client
                    .stall_hb
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                }
            } else {
                warm_complete(
                    &client,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"unstalled": true, "epoch": attempt_epoch.as_u64()}),
                )
                .await;
            }
        }
        "fail" => {
            if let Some(ms) = input.get("sleep_ms").and_then(|v| v.as_u64()) {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            let fail = make_env(
                task_id,
                attempt_epoch,
                IpcMessage::TaskFail {
                    code: "MOCK_FAIL".into(),
                    message: input
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("mock worker forced failure")
                        .to_string(),
                    retryable: false,
                },
            );
            let _ = client.request(fail).await;
        }
        "fail_until_epoch" => {
            let fail_until = input
                .get("fail_until_epoch")
                .and_then(|v| v.as_u64())
                .unwrap_or(1);
            if attempt_epoch.as_u64() <= fail_until {
                let fail = make_env(
                    task_id,
                    attempt_epoch,
                    IpcMessage::TaskFail {
                        code: "TRANSIENT_FAIL".into(),
                        message: format!("failed on epoch {}", attempt_epoch.as_u64()),
                        retryable: true,
                    },
                );
                let _ = client.request(fail).await;
            } else {
                warm_complete(
                    &client,
                    task_id,
                    attempt_epoch,
                    serde_json::json!({"ok": true, "epoch": attempt_epoch.as_u64()}),
                )
                .await;
            }
        }
        "effect_in_flight_then_fail" => {
            let eff_id = EffectId::from_uuid(Uuid::new_v4());
            let eff_env = make_env(
                task_id,
                attempt_epoch,
                IpcMessage::EffectBegin {
                    effect_id: eff_id,
                    capability: Capability::mcp_tool("stripe", "charge", WildcardPolicy::Deny)
                        .unwrap(),
                    idempotency_key: IdempotencyKey::new(format!("eff-fail-{task_id}")).unwrap(),
                    request_digest: ContentDigest::new("b".repeat(64)).unwrap(),
                },
            );
            let _ = client.request(eff_env).await;
            let fail = make_env(
                task_id,
                attempt_epoch,
                IpcMessage::TaskFail {
                    code: "MID_EFFECT_FAIL".into(),
                    message: "failed while effect was in flight".into(),
                    retryable: false,
                },
            );
            let _ = client.request(fail).await;
        }
        "swarm_llm" => {
            if let Some(ms) = input.get("sleep_ms").and_then(|v| v.as_u64()) {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            let prompt = input
                .get("prompt")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("swarm-task-{task_id}"));
            let prio = input
                .get("priority")
                .and_then(|v| v.as_str())
                .unwrap_or("normal");
            match call_local_llm_gateway(task_id, attempt_epoch, prio, &prompt).await {
                Ok((status, _body)) if status == 200 => {
                    warm_complete(
                        &client,
                        task_id,
                        attempt_epoch,
                        serde_json::json!({
                            "ok": true,
                            "llm_status": status,
                            "pid": std::process::id(),
                            "dependency_outputs": dependency_outputs,
                        }),
                    )
                    .await;
                }
                Ok((status, body)) => {
                    let is_budget = status == 402 || body.contains("BUDGET_EXCEEDED");
                    let code = if is_budget {
                        "BUDGET_EXCEEDED"
                    } else {
                        "LLM_ERROR"
                    };
                    let fail = make_env(
                        task_id,
                        attempt_epoch,
                        IpcMessage::TaskFail {
                            code: code.into(),
                            message: format!("gateway returned HTTP {status}: {body}"),
                            retryable: false,
                        },
                    );
                    let _ = client.request(fail).await;
                }
                Err(err) => {
                    let fail = make_env(
                        task_id,
                        attempt_epoch,
                        IpcMessage::TaskFail {
                            code: "LLM_CONNECT_ERROR".into(),
                            message: err,
                            retryable: false,
                        },
                    );
                    let _ = client.request(fail).await;
                }
            }
        }
        "sleep_then_succeed" => {
            let sleep_ms = input
                .get("sleep_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(120);
            tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
            warm_complete(
                &client,
                task_id,
                attempt_epoch,
                serde_json::json!({
                    "ok": true,
                    "pid": std::process::id(),
                    "worker_id": client.worker_id.to_string(),
                    "worker_tags": client.tags,
                    "value": input.get("value").cloned().unwrap_or(serde_json::Value::Null),
                    "dependency_outputs": dependency_outputs,
                }),
            )
            .await;
        }
        _ => {
            warm_step(&client, task_id, attempt_epoch, "step_1", "done").await;
            warm_complete(
                &client,
                task_id,
                attempt_epoch,
                serde_json::json!({
                    "ok": true,
                    "pid": std::process::id(),
                    "worker_id": client.worker_id.to_string(),
                    "worker_tags": client.tags,
                    "value": input.get("value").cloned().unwrap_or(serde_json::Value::Null),
                    "dependency_outputs": dependency_outputs,
                }),
            )
            .await;
        }
    }
}

async fn warm_step(
    client: &MuxClient,
    task_id: TaskId,
    epoch: AttemptEpoch,
    step: &str,
    body: &str,
) {
    let env = make_env(
        task_id,
        epoch,
        IpcMessage::CheckpointCommit {
            step_key: StepKey::new(step).unwrap(),
            schema_version: 1,
            kind: CheckpointKind::Step,
            payload_ref: PayloadRef::Inline {
                media_type: "text/plain".into(),
                body: body.into(),
            },
            payload_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            request_digest: None,
            cost_nano_usd: NanoUsd::ZERO,
        },
    );
    let _ = client.request(env).await;
}

async fn warm_complete(
    client: &MuxClient,
    task_id: TaskId,
    epoch: AttemptEpoch,
    output: serde_json::Value,
) {
    let env = make_env(task_id, epoch, IpcMessage::TaskComplete { output });
    let _ = client.request(env).await;
}

fn make_env(task_id: TaskId, epoch: AttemptEpoch, payload: IpcMessage) -> IpcEnvelope {
    IpcEnvelope {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: Uuid::new_v4(),
        correlation_id: Uuid::new_v4(),
        task_id: Some(task_id),
        attempt_epoch: Some(epoch),
        traceparent: None,
        sent_at: OffsetDateTime::now_utc(),
        payload,
    }
}

async fn call_local_llm_gateway(
    task_id: TaskId,
    epoch: AttemptEpoch,
    priority: &str,
    prompt: &str,
) -> Result<(u16, String), String> {
    let gw =
        std::env::var("ORBIT_GATEWAY_URL").map_err(|_| "ORBIT_GATEWAY_URL not set".to_string())?;
    let host_port = gw
        .trim()
        .strip_prefix("http://")
        .unwrap_or(gw.trim())
        .trim_end_matches('/');
    let mut stream = tokio::net::TcpStream::connect(host_port)
        .await
        .map_err(|e| e.to_string())?;

    let payload = serde_json::json!({
        "model": "gpt-4o-mini",
        "max_tokens": 100,
        "messages": [{"role": "user", "content": prompt}],
    })
    .to_string();

    let req = format!(
        "POST /v1/llm/chat/completions HTTP/1.1\r\n\
         Host: {host_port}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         X-Orbit-Task-Id: {task_id}\r\n\
         X-Orbit-Attempt-Epoch: {}\r\n\
         X-Orbit-Step-Key: llm_0\r\n\
         X-Orbit-Priority: {priority}\r\n\
         Connection: close\r\n\r\n{payload}",
        payload.len(),
        epoch.as_u64()
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .await
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(500);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Ok((status, body))
}

async fn commit_step<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: &mut S,
    task_id: TaskId,
    epoch: AttemptEpoch,
    step: &str,
    body: &str,
) {
    let env = make_env(
        task_id,
        epoch,
        IpcMessage::CheckpointCommit {
            step_key: StepKey::new(step).unwrap(),
            schema_version: 1,
            kind: CheckpointKind::Step,
            payload_ref: PayloadRef::Inline {
                media_type: "text/plain".into(),
                body: body.into(),
            },
            payload_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            request_digest: None,
            cost_nano_usd: NanoUsd::ZERO,
        },
    );
    write_frame(stream, &env).await.unwrap();
    let _ = read_frame(stream).await.unwrap();
}

async fn send_complete<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: &mut S,
    task_id: TaskId,
    epoch: AttemptEpoch,
    output: serde_json::Value,
) {
    let env = make_env(task_id, epoch, IpcMessage::TaskComplete { output });
    write_frame(stream, &env).await.unwrap();
    let _ = read_frame(stream).await.unwrap();
}
