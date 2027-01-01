# ORBIT Security & Sandbox Guarantees

## The 6 Kernel Invariants (`INV-01`–`INV-06`)

1. **`INV-01` Durable-First:** Every state transition, `IN_FLIGHT` effect, and checkpoint commits durably before ack.
2. **`INV-02` Fencing (`attempt_epoch`):** Stale worker writes (`epoch < current`) fail with `409 STALE_EPOCH`.
3. **`INV-03` Mandatory Syscall Boundary:** Raw provider API keys never enter worker env vars, files, or prompts.
4. **`INV-04` Atomic Zero-Overshoot Budgets:** Nested `Fleet -> Workflow -> Task` `NanoUsd` caps enforce `$0.00` overshoot.
5. **`INV-05` No Blind Retry on `OUTCOME_UNKNOWN`:** Mid-effect crashes pause tasks until explicit reconciliation.
6. **`INV-06` Capability Attenuation:** Default-deny; `child_caps ⊆ parent_caps`.

## v1.1 Defenses

- **CaMeL Value-Level Provenance (`P2.1`):** Tracks origin/sink policies recursively through tool JSON arguments. Explicit operator declassification: `POST /v1/tasks/{task_id}/provenance/declassify`.
- **Pre-Context MCP Poisoning Quarantine (`P2.1`):** Auto-quarantines tools with hidden Unicode smuggling, directive tags, or exfiltration phrases (`403 TOOL_DESCRIPTION_POISONED`), paired with SHA-256 rug-pull pinning (`409 TOOL_DEFINITION_DRIFT`).
- **Two-Tier Hardware Sandboxes (`P3.1`):** `SandboxRuntimeBackend::Auto` prefers Firecracker microVM (KVM) -> gVisor (`runsc`) -> hardened OCI / Wasm with IMDS blocking (`169.254.169.254`, `metadata.google.internal`).
