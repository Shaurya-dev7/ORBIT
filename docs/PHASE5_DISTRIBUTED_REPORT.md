# ORBIT Phase 5 — Distributed Execution, Cloud Storage & Tier 2 Sandboxing Report

**Generated:** `2026-12-18T21:18:10Z`  
**Benchmark Artifact:** `target/phase5_distributed_benchmark.json`  
**Mode:** `$0` Local Release Benchmark (`orbitd` + 4 mTLS gRPC Worker Nodes + `ObjectArtifactStore(InMemory)` + `WasmSandboxExecutor`)

---

## 1. Phase 5 Architecture Summary

| Step | Component | Key Capabilities Delivered |
|---|---|---|
| **5.1** | `PostgresStore` (`orbit-state`) | Pure-Rust `sqlx 0.9.1` PostgreSQL backend with `FOR UPDATE SKIP LOCKED` atomic task claiming, `LISTEN/NOTIFY` wakeups, and shared `StateStore` conformance suite (`conformance_sqlite` + `conformance_postgres`). |
| **5.2** | `ObjectArtifactStore` (`orbit-state`) | Unified `Arc<dyn ArtifactStore>` trait with S3/MinIO-compatible `object_store 0.14.3` backend, multipart streaming above threshold, and SHA-256 integrity verification on every read. |
| **5.3** | `orbit-grpc` (`OrbitWorkerService`) | Generic `Arc<dyn StateStore>` control plane, vendored `protoc-bin-vendored 3.3` + `tonic 0.14` bidirectional streaming, TLS/mTLS, constant-time Bearer auth, `INV-01`/`INV-02`/`INV-05` enforcement. |
| **5.4** | Multi-Node Scheduler & Preemption | Bare tag + `key=value` label placement, exact cross-multiplication least-loaded balancing, `POST /v1/workers/{id}/drain`, silent-partition heartbeat-timeout reaper, cooperative `Critical` preemption with `INV-05` `in_flight` guard. |
| **5.5** | `orbit-sandbox` (Tier 2 Isolation) | Portable `WasmSandboxExecutor` (`wasmtime 48.0.12` LTS with linear memory caps, deterministic fuel, and epoch interruption) + hardened `OciContainerExecutor` (`--network=none`, `--read-only`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`, `--memory`, `--pids-limit`, `--user=65532:65532`). |

---

## 2. Measured Distributed Chaos & Sandbox Benchmark Results

Executed via `cargo run --release -p orbit-grpc --example orbit_phase5_distributed_bench` with 4 mTLS + Bearer-authenticated remote worker nodes (`node-us-cpu-1`, `node-us-cpu-2`, `node-eu-gpu-1`, `node-sandbox-1`):

| Metric | Measured Value |
|---|---:|
| **Transport & Security** | `gRPC mTLS + Bearer` |
| **Artifact Backend** | `ObjectArtifactStore(InMemory)` |
| **Connected Remote Nodes** | `4` |
| **Total Tasks Submitted / Completed** | `61` submitted / `60` completed (`1` intentionally paused `OUTCOME_UNKNOWN`) |
| **GPU Placement Accuracy (`region=eu-west`)** | `100.0%` |
| **Wasm Sandbox Tag Placement Accuracy (`sandbox:wasm`)** | `100.0%` |
| **CPU Least-Loaded Balance (`node-1` / `node-2`)** | `18` / `18` |
| **Abrupt Disconnect Failover (`epoch=1 -> epoch=2`)** | `91 ms` |
| **Silent Partition Heartbeat-Timeout Failover** | `581 ms` |
| **Mid-Effect Remote Disconnect (`INV-05`)** | `Paused` + `OutcomeUnknown` (`true`) |
| **Graceful Node Drain (`0` new dispatches after drain)** | `true` |
| **Cooperative Preemptions (`Critical` over `Low`)** | `1` (`0` lost checkpoints) |
| **Remote Dispatches Total** | `64` |
| **Tier 2 Wasm Valid Calls (`25` runs)** | `p50 = 2.417 ms`, `p95 = 3.554 ms` |
| **Adversarial Wasm Infinite Loop (`max_wasm_fuel`)** | Blocked (`SANDBOX_QUOTA_EXCEEDED`) |
| **Adversarial Wasm OOM (`memory.grow` > quota)** | Blocked (`true`) |
| **Total Benchmark Wall Time** | `2,254 ms` |

---

## 3. Honest Scope & CI Verification Notes

- **Local `$0` Benchmark Scope:** The local release benchmark exercises `SqliteStore` + `ObjectArtifactStore(InMemory)` + mTLS loopback gRPC + `WasmSandboxExecutor` with zero external cloud dependencies.
- **External Backend & Live Docker CI:** Live PostgreSQL (`conformance_postgres`), MinIO/S3 (`artifact_conformance_s3_live`), and live Docker OCI container execution (`orbit-sandbox --test sandbox_e2e`) are wired and gated in `.github/workflows/postgres-ci.yml`, `.github/workflows/s3-ci.yml`, and `.github/workflows/sandbox-ci.yml`.
- **OCI Host Availability:** On hosts without a running Docker/Podman daemon, `GET /v1/health` reports `oci_sandbox_available: false` while `wasm_sandbox_enabled: true` remains active across Windows, Linux, and macOS.
