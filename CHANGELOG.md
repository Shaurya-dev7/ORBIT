# Changelog

All notable changes to **ORBIT** are documented in this file.

## [1.0.0] - 2026-12-19

### Phase 1 — ORBIT Local Kernel
- Pure, zero-I/O `orbit-core` domain crate (9-state Task FSM, monotonic `AttemptEpoch` fencing, atomic fixed-point `NanoUsd` hierarchical budgets, default-deny capability attenuation, immutable agent registry, checkpoints, side-effect ledger, and event envelope).
- `orbit-state` SQLite WAL persistence (>= 3.54.0) and SHA-256 content-addressed `LocalArtifactStore`.
- `orbit-worker` OS process supervisor with `env_clear()` secret scrubbing and cross-platform Local IPC.
- `orbit-gateway` mandatory LLM syscall boundary with `SecretVault`, global RPM/TPM shaper, and loop circuit breaker.
- `orbit-api` Axum HTTP/JSON `/v1/...` control plane, `orbitd` daemon, `orbit` CLI, and thin Python SDK (`sdk/python`).

### Phase 2 — Hardening, Determinism & Tool Governance
- SQLite reader/writer pool separation (`BEGIN IMMEDIATE`) and startup reconciliation.
- 120-scenario seeded chaos & crash-recovery harness (`chaos_100`).
- Zero-network `RecordedReplay` and `HybridFork` execution modes.
- External Tool & MCP Syscall Gateway with cryptographic tool pinning, dynamic taint lattice, and artifact context paging.
- OpenTelemetry GenAI distributed tracing, measured vs. estimated metrics, and progress-aware velocity watchdog.
- Warm multiplexed worker pools (`2.41s` -> `57.8ms` Python E2E) and `orbit top` live TUI.

### Phase 3 — Multi-Agent Swarm Coordination
- Priority-tiered Deficit Round-Robin (DRR) fair-share scheduler, placement tags/labels, and admission backpressure.
- Acyclic Task DAGs, dynamic child spawning with attenuated capabilities, and quorum barriers.
- Versioned Shared Blackboard with CAS conflict policies, atomic multi-key transactions, and TTL resource leases.
- Typed agent mailboxes, pub-sub topics, DLQs, and workflow subtree supervision.
- Minimal TypeScript SDK (`sdk/typescript`) and 126-agent swarm stress verification.

### Phase 4 — Intelligent Multi-Model Orchestration & Live NVIDIA NIM Proof
- Model Registry, policy-driven `Automatic` / `Fixed` / `Fallback` router, exact-key response cache, and `85%` budget tier restriction.
- Untrusted `PlanningEngine` with Rust kernel DAG/capability/budget validation and bounded replanning.
- Artifact-backed `ContextBuilderService` and `VerificationEngine`.
- Live 10-model NVIDIA NIM real-world benchmark (`AEGIS_CORE_REALWORLD_REPORT.md`).

### Phase 5 — ORBIT Distributed
- Production `PostgresStore` with `FOR UPDATE SKIP LOCKED`, `LISTEN/NOTIFY` wakeups, and backend conformance suite.
- S3-compatible `ObjectArtifactStore` (`object_store` + multipart upload + offline SigV4 presigned URLs).
- Bidirectional gRPC/Protobuf remote worker transport (`orbit-grpc`) with TLS/mTLS.
- Multi-node least-loaded scheduling, heartbeat partition reaper, and cooperative preemption.
- Tier 2 Wasmtime/WASI & hardened OCI container sandboxes.

### Phase 6 — Enterprise & v1.0.0 Release
- Multi-tenancy, SHA-256 hashed `orb_...` API keys, HS256/RS256 OIDC JWT auth, pure RBAC, PostgreSQL RLS, and tamper-evident audit export.
- Drop-in `POST /v1/chat/completions` OpenAI gateway alias plus `orbit_sdk.adapters` (`OpenAI`, `LangGraph`, `CrewAI`).
- Real-time tenant-scoped SSE event stream (`/v1/events/stream`), CORS, `--ui-dir` SPA hosting, and React/TypeScript Web Ops Dashboard (`web/`).
- Canonical OpenAPI `3.1.0` contract (`GET /v1/openapi.json`) and hardened production deployment stack (`deploy/`).
