//! Tier 2 Isolation Sandbox tests: Wasmtime fuel/OOM/JSON-ABI containment + hardened OCI args.

use std::collections::BTreeMap;

use orbit_core::{CapabilitySet, ComputeQuota, IsolationTier, SandboxPolicy};
use orbit_sandbox::{
    build_oci_run_args, OciContainerExecutor, OciContainerSpec, OciMount, SandboxExecRequest,
    SandboxExecutor, SandboxPayload, WasmSandboxExecutor,
};
use time::OffsetDateTime;

fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

#[tokio::test]
async fn valid_wasm_json_abi_and_numeric_abi() {
    let exec = WasmSandboxExecutor::new().unwrap();

    // JSON ABI guest: echoes the input bytes back out from linear memory.
    let json_wat = r#"
        (module
            (memory (export "memory") 1)
            (global $bump (mut i32) (i32.const 1024))
            (func (export "alloc") (param $len i32) (result i32)
                (local $ptr i32)
                (local.set $ptr (global.get $bump))
                (global.set $bump (i32.add (global.get $bump) (local.get $len)))
                (local.get $ptr)
            )
            (func (export "run") (param $ptr i32) (param $len i32) (result i64)
                (i64.or
                    (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
                    (i64.extend_i32_u (local.get $len))
                )
            )
        )
    "#;
    let wasm_bytes = wat::parse_str(json_wat).unwrap();
    let res = exec
        .execute(SandboxExecRequest {
            policy: SandboxPolicy::default_wasm(),
            active_caps: CapabilitySet::new(),
            payload: SandboxPayload::Wasm {
                wasm_bytes,
                input_json: serde_json::json!({ "op": "echo", "value": 42 }),
            },
            now: now(),
        })
        .await
        .unwrap();

    assert_eq!(
        res.output_json,
        serde_json::json!({ "op": "echo", "value": 42 })
    );
    assert_eq!(res.metrics.tier, IsolationTier::Tier2Wasm);
    assert!(res.metrics.fuel_consumed.unwrap_or(0) > 0);
    assert!(!res.metrics.timed_out);
    assert!(!res.metrics.quota_exceeded);

    // Lightweight numeric ABI fallback: run(i64) -> i64
    let num_wat = r#"
        (module
            (func (export "run") (param $x i64) (result i64)
                (i64.mul (local.get $x) (i64.const 3))
            )
        )
    "#;
    let num_bytes = wat::parse_str(num_wat).unwrap();
    let num_res = exec
        .execute(SandboxExecRequest {
            policy: SandboxPolicy::default_wasm(),
            active_caps: CapabilitySet::new(),
            payload: SandboxPayload::Wasm {
                wasm_bytes: num_bytes,
                input_json: serde_json::json!(14),
            },
            now: now(),
        })
        .await
        .unwrap();
    assert_eq!(num_res.output_json, serde_json::json!({ "result": 42 }));
}

#[tokio::test]
async fn adversarial_wasm_infinite_loop_hits_fuel_quota() {
    let exec = WasmSandboxExecutor::new().unwrap();
    let loop_wat = r#"
        (module
            (func (export "run") (param i64) (result i64)
                (loop $l
                    (br $l)
                )
                (i64.const 0)
            )
        )
    "#;
    let wasm_bytes = wat::parse_str(loop_wat).unwrap();
    let mut policy = SandboxPolicy::default_wasm();
    policy.quota.max_wasm_fuel = Some(100_000);

    let err = exec
        .execute(SandboxExecRequest {
            policy,
            active_caps: CapabilitySet::new(),
            payload: SandboxPayload::Wasm {
                wasm_bytes,
                input_json: serde_json::json!(1),
            },
            now: now(),
        })
        .await
        .unwrap_err()
        .into_core();
    assert_eq!(err.code(), "SANDBOX_QUOTA_EXCEEDED");
}

#[tokio::test]
async fn adversarial_wasm_oom_hits_linear_memory_cap() {
    let exec = WasmSandboxExecutor::new().unwrap();
    // Attempts to grow memory by 1024 pages (64 MiB) under a 1 MiB cap.
    let oom_wat = r#"
        (module
            (memory 1)
            (func (export "run") (param i64) (result i64)
                (if (i32.eq (memory.grow (i32.const 1024)) (i32.const -1))
                    (then (unreachable))
                )
                (i64.const 1)
            )
        )
    "#;
    let wasm_bytes = wat::parse_str(oom_wat).unwrap();
    let mut policy = SandboxPolicy::default_wasm();
    policy.quota.max_memory_bytes = 1024 * 1024; // 1 MiB

    let err = exec
        .execute(SandboxExecRequest {
            policy,
            active_caps: CapabilitySet::new(),
            payload: SandboxPayload::Wasm {
                wasm_bytes,
                input_json: serde_json::json!(1),
            },
            now: now(),
        })
        .await
        .unwrap_err()
        .into_core();
    assert!(
        err.code() == "SANDBOX_QUOTA_EXCEEDED" || err.code() == "SANDBOX_EXECUTION_FAILED",
        "expected OOM failure, got {}",
        err.code()
    );
}

#[tokio::test]
async fn hardened_oci_args_and_optional_live_container() {
    let mut policy = SandboxPolicy::default_container();
    policy.allowed_env_keys.push("LOG_LEVEL".into());
    let mut env = BTreeMap::new();
    env.insert("LOG_LEVEL".into(), "info".into());
    env.insert("OPENAI_API_KEY".into(), "sk-should-never-appear".into());

    let spec = OciContainerSpec {
        image: "alpine:3.20".into(),
        command: vec!["echo".into(), "hello".into()],
        mounts: vec![OciMount {
            host_path: "/workspace/input".into(),
            container_path: "/data".into(),
            read_only: true,
        }],
        env,
    };

    let args = build_oci_run_args("orbit-test-sbx", &spec, &policy).unwrap();
    assert!(args.contains(&"--network=none".to_string()));
    assert!(args.contains(&"--read-only".to_string()));
    assert!(args.contains(&"--cap-drop=ALL".to_string()));
    assert!(args.contains(&"--security-opt=no-new-privileges:true".to_string()));
    assert!(args.contains(&"--user=65532:65532".to_string()));
    assert!(args.contains(&format!(
        "--memory={}",
        ComputeQuota::default_container().max_memory_bytes
    )));
    assert!(args.contains(&format!(
        "--memory-swap={}",
        ComputeQuota::default_container().max_memory_bytes
    )));
    assert!(args.contains(&"--ipc=none".to_string()));
    assert!(args.contains(&"--pids-limit=64".to_string()));
    assert!(args.contains(&"LOG_LEVEL".to_string()));
    assert!(
        !args.iter().any(|a| a.contains("LOG_LEVEL=info")),
        "env values must not leak into host argv"
    );
    assert!(!args.iter().any(|a| a.contains("OPENAI_API_KEY")));

    // Rejects docker.sock mount
    let mut bad_spec = spec.clone();
    bad_spec.mounts.push(OciMount {
        host_path: "/var/run/docker.sock".into(),
        container_path: "/var/run/docker.sock".into(),
        read_only: false,
    });
    assert_eq!(
        build_oci_run_args("orbit-bad", &bad_spec, &policy)
            .unwrap_err()
            .code(),
        "SANDBOX_POLICY_VIOLATION"
    );

    // Optional live Docker execution test (skips cleanly if Docker is absent locally).
    let oci = OciContainerExecutor::default();
    if oci.is_available().await {
        let live_spec = OciContainerSpec {
            image: "alpine:3.20".into(),
            command: vec!["echo".into(), r#"{"ok":true}"#.into()],
            mounts: vec![],
            env: BTreeMap::new(),
        };
        let res = oci
            .execute(SandboxExecRequest {
                policy: SandboxPolicy::default_container(),
                active_caps: CapabilitySet::new(),
                payload: SandboxPayload::Oci(live_spec),
                now: now(),
            })
            .await
            .unwrap();
        assert_eq!(res.metrics.tier, IsolationTier::Tier2Container);
        assert_eq!(res.output_json, serde_json::json!({ "ok": true }));
    }
}

#[tokio::test]
async fn concurrent_wasm_executions_share_single_epoch_ticker_without_false_timeouts() {
    let exec = WasmSandboxExecutor::new().unwrap();
    let wasm_bytes = wat::parse_str(
        r#"(module
            (func (export "run") (param i64) (result i64)
                local.get 0
                i64.const 1
                i64.add)
        )"#,
    )
    .unwrap();

    let mut policy = SandboxPolicy::default_wasm();
    policy.quota = ComputeQuota {
        max_wall_time_ms: 80,
        ..ComputeQuota::default_wasm()
    };

    let mut handles = Vec::new();
    for i in 0..8i64 {
        let ex = exec.clone();
        let p = policy.clone();
        let bytes = wasm_bytes.clone();
        handles.push(tokio::spawn(async move {
            ex.execute(SandboxExecRequest {
                policy: p,
                active_caps: CapabilitySet::new(),
                payload: SandboxPayload::Wasm {
                    wasm_bytes: bytes,
                    input_json: serde_json::json!(i),
                },
                now: now(),
            })
            .await
        }));
    }

    for (i, h) in handles.into_iter().enumerate() {
        let res = h.await.unwrap().expect("must not falsely timeout");
        assert_eq!(res.output_json["result"], serde_json::json!(i as i64 + 1));
    }
}
