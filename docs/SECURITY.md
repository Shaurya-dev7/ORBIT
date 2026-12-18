# ORBIT — Security & Untrusted Plan Model (`SECURITY.md`)

**Status:** Core capability attenuation & normalization implemented in `orbit-core`; Gateway vault, process supervision, and plan approval gates planned/proposed.

---

## 1. Four-Layer Security Architecture

1. **Authentication:** Short-lived, task-and-epoch-scoped tokens for workers; local API key / OIDC for operators.
2. **Authorization (Implemented in `orbit-core`):** Default-deny `CapabilitySet` (`llm`, `mcp_tool`, `fs_read`, `fs_write`, `net_egress`, `state_read`, `state_write`) with fail-closed normalization rejecting `\0`, `\`, `..`, `.`, `%2e`, `%2f`, `%5c`, segment-boundary prefix checks, live revocation (`revoke()`), and strict child attenuation (`child_caps ⊆ parent_caps` and `child_expires_at <= parent.expires_at`).
3. **Runtime Isolation:** Separate OS processes provide **fault isolation** (not a security sandbox). Untrusted code requires dedicated OS identities, restricted FS/network, Linux namespaces/seccomp/cgroups, or containers.
4. **Secret Vault Isolation:** Raw provider API keys and OAuth tokens live exclusively inside the `orbitd` Gateway Vault and are injected out-of-band; workers never receive raw secrets in env vars, files, or prompts.

---

## 2. Threat Model for Untrusted Planning LLMs (`CAP-012`)

Because user prompts or retrieved research artifacts may contain **prompt injections**, the Planning LLM is treated as an **untrusted proposer**:

| Threat | Kernel Mitigation |
| :--- | :--- |
| **Capability Escalation via Plan** | `PlanValidator` checks every `PlannedTaskNode.required_capabilities` against the target `AgentSpec.capability_ceiling`; excess grants are rejected (`CAPABILITY_CEILING_EXCEEDED`). |
| **Infinite Replan / Spend Spiral** | Planning and verification calls are pre-reserved against `BudgetHierarchy`; `max_replans` hard-caps replanning depth. |
| **High-Risk Plan Execution** | Plans requesting gated capabilities (e.g., `fs_write`, `net_egress`, external mutations) or exceeding `approval_threshold_nano_usd` pause in `PAUSED` until explicit `orbit approve`. |
| **Cross-Model Data Leakage** | `ContextBuilder` filters shared artifacts by scope ACLs and only passes declared `context_bindings`, never raw system prompts or sibling private state. |
| **Audit Tampering** | Every plan validation, capability allow/deny, revocation, and approval is recorded in the append-only event journal (`EventKind`). |
