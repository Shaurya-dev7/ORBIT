# ORBIT — Userspace Execution Kernel for Autonomous AI Agents (`v1.0.0`)

ORBIT is a Rust-based userspace execution kernel (`orbitd`) that governs autonomous AI agents with deterministic crash recovery, monotonic epoch fencing, atomic fixed-point budgets, default-deny capabilities, out-of-band secret injection, and multi-agent coordination.

---

## The 6 Non-Negotiable Kernel Invariants

1. **`INV-01` Durable-First:** Every legal task transition, external side-effect `IN_FLIGHT` record, and checkpoint is durably persisted before acknowledgment and emits an append-only causal event.
2. **`INV-02` Monotonic Fencing (`attempt_epoch`):** Every dispatch increments `attempt_epoch`. Stale workers presenting `epoch < current_epoch` are rejected with `STALE_EPOCH`.
3. **`INV-03` Mandatory Syscall Boundary:** All LLM and tool/MCP calls pass through ORBIT's gateway (`SecretVault` injects outbound headers; raw API keys never enter worker processes).
4. **`INV-04` Atomic Zero-Overshoot Budgets:** Nested `Fleet -> Workflow -> Task` fixed-point `NanoUsd` budgets pre-reserve atomically before dispatch (`0.00` overshoot under concurrency).
5. **`INV-05` No Blind Retry on `OUTCOME_UNKNOWN`:** Crashes during `IN_FLIGHT` external side effects transition to `OUTCOME_UNKNOWN` and `PAUSED`, requiring explicit reconciliation or `orbit approve`.
6. **`INV-06` Capability Attenuation:** Default-deny capability grants; child tasks strictly satisfy `child_caps <= parent_caps`.

---

## Phase 1–6 Implementation Status (`v1.0.0`)

| Phase | Scope | Status |
|---|---|---|
| **Phase 1** | Pure `orbit-core` FSM, budgets, capabilities, SQLite WAL, OS worker supervisor, LLM gateway, `orbit` CLI, Python SDK | Complete |
| **Phase 2** | Reader/writer SQLite separation, 120-scenario chaos harness, `$0` `RecordedReplay` / `HybridFork`, MCP pinning, taint lattice, OTel, warm worker pools | Complete |
| **Phase 3** | DRR fair-share scheduler, acyclic DAGs, quorum barriers, CAS shared blackboard & leases, typed mailboxes/DLQs, TypeScript SDK | Complete |
| **Phase 4** | Policy-driven Model Router, exact-key cache, untrusted `PlanningEngine`, `ContextBuilderService`, `VerificationEngine`, live NVIDIA NIM proof | Complete |
| **Phase 5** | Production `PostgresStore` (`SKIP LOCKED` + `LISTEN/NOTIFY`), S3 `ObjectArtifactStore`, mTLS gRPC remote workers, multi-node scheduling, Wasmtime & OCI sandboxes | Complete |
| **Phase 6** | Multi-tenancy, hashed `orb_` API keys, OIDC/JWT + RBAC + RLS, `OpenAI`/`LangGraph`/`CrewAI` adapters, SSE + React Ops UI, OpenAPI 3.1, Helm/Docker/Fly deploy | Complete |
| **Phases U1–U5** | Atomic claim verification & surgical repair, BM25 + vector RRF hybrid memory, TTFT/TPOT prefix-affinity routing, `QuarantinedReader` + parameter-bound capabilities + PII guardrails, `VirtualClock` + `http_push` workers + cluster fairness, TS SDK + Web parity, offline Ed25519 licensing & `1.0.0` alignment | Complete |

---

## Offline Commercial Licensing (`ORBIT_LICENSE_KEY`)

- Community mode is active by default with zero configuration (`LicenseStatus::community()`).
- For air-gapped commercial deployments, set `ORBIT_LICENSE_KEY=orb_lic_v1...` (and optional `ORBIT_LICENSE_PUBLIC_KEY` hex) — verified offline via Ed25519 (`orbit license verify <key>`), with zero phone-home network calls.

---

## One-Command Website + Cloud Quickstart (`http://localhost:3000/`)

```bash
# Automatically installs missing site/ & cloud/ deps, starts orbitd (if Rust is installed),
# Cloud Worker BFF, Cloud Vite (/app/), and B2B Astro (/) behind one origin, and opens your browser.
npm run dev
```

- **B2B Site:** `http://localhost:3000/`
- **Cloud Home:** `http://localhost:3000/app/`
- **Cloud Login:** `http://localhost:3000/app/login`
- **API Health:** `http://localhost:3000/api/health`
- **Optional config:** Create `.env.local` and/or `cloud/.dev.vars` to enable Neon Auth and live provider keys. Fresh clones still boot cleanly with safe local dev defaults (`--no-open` skips auto-launching the browser).

---

## 5-Minute Quickstart (`ORBIT Local`)

```bash
# 1. Start the local single-node kernel (SQLite WAL, zero external dependencies)
cargo run --bin orbitd

# 2. Check health & OpenAPI 3.1 contract
cargo run --bin orbit -- status
curl http://127.0.0.1:8080/v1/openapi.json
```

### Drop-In OpenAI Gateway Wedge & Framework Adapters (`sdk/python`)
```python
from orbit_sdk import TaskContext
from orbit_sdk.adapters import OrbitOpenAIClient, orbit_langgraph_node, wrap_orbit_tool

# OpenAI drop-in client routed through POST /v1/chat/completions with $0 crash replay
client = OrbitOpenAIClient(ctx, step_key_prefix="chat")
resp = client.chat.completions.create(model="gpt-4o-mini", messages=[{"role": "user", "content": "Hello"}])
```
See runnable examples under [examples/adapters/](file:///d:/Projects/ORBIT/examples/adapters/).

---

## Distributed & Enterprise Quickstart

- **Storage & Artifacts:** `--database-url postgres://...` + `ORBIT_ARTIFACT_STORE_URL=s3://...`
- **Remote Workers:** `--grpc-bind 0.0.0.0:9090` + `orbit worker connect http://orbitd:9090`
- **Auth & Web Ops Dashboard:** `--auth-mode hybrid --bootstrap-admin-key orb_... --ui-dir web/dist`
- **Production Stack:** See [deploy/Dockerfile.prod](file:///d:/Projects/ORBIT/deploy/Dockerfile.prod), [deploy/docker-compose.prod.yml](file:///d:/Projects/ORBIT/deploy/docker-compose.prod.yml), [deploy/helm/orbit/Chart.yaml](file:///d:/Projects/ORBIT/deploy/helm/orbit/Chart.yaml), and [deploy/fly.toml](file:///d:/Projects/ORBIT/deploy/fly.toml).

---

## Verified Evidence & Engineering Reports

- [V1_RELEASE_READINESS_REPORT.md](file:///d:/Projects/ORBIT/docs/V1_RELEASE_READINESS_REPORT.md)
- [BENCHMARK_REPORT.md](file:///d:/Projects/ORBIT/docs/BENCHMARK_REPORT.md)
- [RECOVERY_REPORT.md](file:///d:/Projects/ORBIT/docs/RECOVERY_REPORT.md)
- [SECURITY_REPORT.md](file:///d:/Projects/ORBIT/docs/SECURITY_REPORT.md)
- [PHASE3_SWARM_REPORT.md](file:///d:/Projects/ORBIT/docs/PHASE3_SWARM_REPORT.md)
- [AEGIS_CORE_REALWORLD_REPORT.md](file:///d:/Projects/ORBIT/docs/AEGIS_CORE_REALWORLD_REPORT.md)
- [PHASE5_DISTRIBUTED_REPORT.md](file:///d:/Projects/ORBIT/docs/PHASE5_DISTRIBUTED_REPORT.md)
- [Public Production Gauntlet (`benchmarks/orbit_production_gauntlet/`)](benchmarks/orbit_production_gauntlet/README.md) — `$0` reproducible 6-scenario `pass^3` benchmark ([Results](benchmarks/orbit_production_gauntlet/RESULTS.md))
- [ORBIT Agent Skill (`skills/orbit/SKILL.md`)](skills/orbit/SKILL.md) — Drop-in skill pack for Claude Code, Cursor, and Codex
