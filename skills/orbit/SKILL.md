---
name: orbit
description: Build reliable, zero-overshoot, crash-safe multi-agent AI workflows on ORBIT (v1.1) across Python, TypeScript, and any OpenAI-compatible SDK.
---

# ORBIT (`v1.1`) — Agent Execution Kernel Skill

ORBIT (`orbitd`) is a Rust-backed execution kernel for multi-agent workflows. Run `orbit guide <topic>` offline (`quickstart`, `decorators`, `gateway`, `security`, `traps`) for embedded, version-pinned docs.

## v1.1 Highlights

- **Zero-Rewrite DX (`P0.1`):** Python `OrbitApp` (`@app.agent` / `@app.step`), TypeScript `OrbitApp` (`app.agent` / `app.step` / `app.effect`), 3-line `OrbitLangGraphSaver`, `OrbitOpenAIAgentsRunner` / `wrap_openai_client`, `auto_short_circuit_simple`, `auto_inject_parent_context`.
- **3-Tier Verification Cascade (`P0.2`):** Deterministic Rust -> small per-source verifier -> multi-candidate cross-family judge failover (`strict_cross_family`, `small_verifier_model_id`).
- **Cache-Safe Compaction & Soft Budgets (`P1.1`–`P1.2`):** Indivisible tool-call/tool-result spans, EMA token calibration, bounded LRU prefix affinity, AIMD per-provider concurrency, RAII `ProbeLease`, and `soft_downgrade_ratio` / `soft_downgrade_model_id` on `BudgetLimits`.
- **CaMeL Provenance & MCP Quarantine (`P2.1`):** Recursive argument provenance (`ProvenanceEnforcementMode::ValueLevel`), `POST /v1/tasks/{task_id}/provenance/declassify`, automatic MCP poisoning quarantine (`403 TOOL_DESCRIPTION_POISONED`), and SHA-256 rug-pull pinning (`409 TOOL_DEFINITION_DRIFT`).
- **Hardware Sandboxes & `SingleFlight` (`P3.1`–`P4.1`):** Firecracker microVM + gVisor (`runsc`) + IMDS blocking, and tenant-scoped `SingleFlight` coalescing (`x-orbit-singleflight: true` / `x-orbit-coalesced: true`).

## 1. Quick Start (1-Command Launch)

```bash
# Local zero-config mode (SQLite WAL + LocalArtifactStore + Web Ops Console)
orbit up --ui-dir web/dist

# Or Docker Compose production stack (PostgreSQL 17 + RustFS S3 + OpenTelemetry)
docker compose -f deploy/docker-compose.prod.yml up -d
```

Default local control plane & Web UI: `http://127.0.0.1:8080`

## 2. The 6 Kernel Invariants (`INV-01`–`INV-06`)

1. **`INV-01` Durable-First:** Every task transition, `IN_FLIGHT` effect, and checkpoint is durably persisted before acknowledgment.
2. **`INV-02` Fencing (`attempt_epoch`):** Every dispatch increments `attempt_epoch`; stale writes (`epoch < current`) are rejected with `409 STALE_EPOCH`.
3. **`INV-03` Mandatory Syscall Boundary:** All LLM & tool calls route through `orbitd`; raw provider API keys never enter worker env vars or prompts.
4. **`INV-04` Atomic Zero-Overshoot Budgets:** Nested `Fleet -> Workflow -> Task` `NanoUsd` budgets pre-reserve before dispatch and settle/refund actual cost (`0.00` overshoot).
5. **`INV-05` No Blind Retry on `OUTCOME_UNKNOWN`:** Crashes during `IN_FLIGHT` external effects transition tasks to `PAUSED` (`OUTCOME_UNKNOWN`) until explicit reconciliation (`resolve_effect`).
6. **`INV-06` Capability Attenuation:** Default-deny; child tasks satisfy `child_caps ⊆ parent_caps` with optional `bound_params`.

## 3. 5-Minute OpenAI Gateway Wedge (Drop-In)

Point any OpenAI-compatible client (Python `openai`, TypeScript `openai`, Vercel AI SDK, OpenAI Agents SDK) at `orbitd`:

- `POST /v1/chat/completions` (sync & `"stream": true` SSE pass-through)
- `POST /v1/responses` (2026 Responses API translated across all 24 ORBIT providers)
- `POST /v1/embeddings` (vault-injected embeddings with budget & PII enforcement)

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:8080/v1", api_key="orb_or_local")
resp = client.responses.create(
    model="gpt-4o-mini",
    input="Summarize the architecture",
    extra_headers={"x-orbit-task-id": task_id, "x-orbit-attempt-epoch": "1", "x-orbit-step-key": "s1"},
)
```

## 4. Python SDK (`orbit_sdk`) Patterns

### Durable Steps, Tools & `OUTCOME_UNKNOWN` Safety

```python
from orbit_sdk import TaskContext

def run(ctx: TaskContext) -> dict:
    # Step 1: Checkpointed LLM call ($0 replay on crash/resume)
    plan = ctx.llm(model="gpt-4o-mini", messages=[{"role": "user", "content": "Plan"}], step_key="plan-1")

    # Read-only parallel tool batch (INV-05 deduplicated & bounded)
    batch = ctx.tool_batch([
        {"tool_name": "search_docs", "arguments": {"q": "rate limits"}},
        {"tool_name": "fetch_status", "arguments": {"service": "api"}},
    ])

    # Mutating tool (tracks IN_FLIGHT -> OUTCOME_UNKNOWN on crash)
    receipt = ctx.tool("charge-1", "pay_webhook", {"to": "vendor@acme.io", "amount": 49})
    return {"plan": plan, "batch": batch, "receipt": receipt}
```

### 1-RTT Hybrid RRF Memory (`PUT /v1/state` + `search_state`)

```python
emb = client.create_embeddings(task_id, 1, model="text-embedding-3-small", input_data="vLLM p95 latency 14.2s")
vec = emb["data"][0]["embedding"]

# Write compact summary + vector embedding (via TaskContext)
ctx.state_write("workflow", wf_id, "perf_finding", {"p95": 14.2}, summary="vLLM p95 latency 14.2s", embedding=vec)

# Retrieve & hydrate top-k hits in 1 RTT
hits = client.search_state(
    "slow inference delay",
    scope_kind="workflow",
    scope_id=str(wf_id),
    hydrate_top_k=4,
    query_embedding=q_vec,
    task_id=task_id,
    attempt_epoch=1,
)
```

### `InventoryGrounding` + `AtomicClaims` Surgical Verification

```python
from orbit_sdk import VerificationCheckSpec

checks = [
    VerificationCheckSpec.inventory_grounding(["corpus:doc-1"]),
    VerificationCheckSpec.atomic_claims(
        routing_mode={"mode": "automatic"},
        evidence_context_bundle_id=bundle.bundle_id,
        producer_model_id="nvidia:meta/llama-3.1-70b-instruct",
        enforce_cross_family=True,
    ),
]
ver = client.run_verification(workflow_id=wf_id, task_id=task_id, target_output={"text": draft}, policy={"checks": [c.model_dump(mode="json", by_alias=True, exclude_none=True) for c in checks]})
```

### CaMeL `QuarantinedReader` + Parameter-Bound Capabilities

```python
# Isolate untrusted text: parent task remains Clean!
extracted = client.quarantined_extract(
    task_id,
    1,
    untrusted_text=external_html,
    extraction_goal="Extract vendor and amount",
    output_schema={"type": "object", "properties": {"vendor": {"type": "string"}, "amount": {"type": "number"}}},
)
```

Freeze sensitive tool parameters (`bound_params={"to": "approved@company.com"}`) on `CapabilityGrantDto` so prompt-injected argument hijacking is blocked with `403 PARAMETER_BINDING_VIOLATION`.

### Swarm `auto_steer_topics` & Serverless `http_push` Verification

```python
# Subscribe sibling task at submission time
task_b = client.submit_task(
    workflow_id=wf_id,
    agent_id=aid,
    agent_version="1.0.0",
    idempotency_key=f"b-{wf_id}",
    input_data={},
    requested_capabilities=caps,
    auto_steer_topics=["workflow.breakthroughs"],
)

# Verify serverless http_push webhook signatures in constant time
from orbit_sdk import verify_orbit_webhook_signature
assert verify_orbit_webhook_signature(secret, raw_body, request.headers["X-Orbit-Signature"])
```

## 5. TypeScript SDK (`@orbit/sdk`) Patterns

```ts
import { OrbitClient, verifyOrbitWebhookSignature } from "@orbit/sdk";

const client = new OrbitClient({ baseUrl: "http://127.0.0.1:8080" });
const resp = await client.responsesCreate(taskId, 1, {
  model: "gpt-4o-mini",
  input: "Summarize telemetry",
  step_key: "ts-resp-1",
});
const emb = await client.createEmbeddings(taskId, 1, {
  model: "text-embedding-3-small",
  input: "ORBIT hybrid memory",
});
```
