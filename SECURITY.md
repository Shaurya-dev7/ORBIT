# Security Policy

## 4-Layer ORBIT Security Model

1. **Control-Plane Authentication, RBAC & Tenant Isolation:**
   - Supports `local` (default zero-config), `api_key` (SHA-256 hashed `orb_...` keys — plaintext is never persisted), `oidc_jwt` (HS256 / RS256 with `iss`, `aud`, `exp` validation), and `hybrid`.
   - Least-privilege RBAC (`Admin`, `Operator`, `Developer`, `Viewer`, `Worker`) enforced in `orbit-core::auth`.
   - PostgreSQL Row-Level Security (`orbit_tenant_isolation`) and tenant-scoped SQLite queries prevent cross-tenant leakage.
2. **Default-Deny Capabilities & Attenuation (`INV-06`):**
   - Agents start with zero implicit permissions; tasks cannot exceed their blueprint's `capability_ceiling`, and child tasks strictly satisfy `child_caps ⊆ parent_caps` and `child_expires_at <= parent.expires_at`.
   - Path-safe fail-closed normalization rejects `\0`, `\`, `..`, `.`, `%2e`, `%2f`, `%5c`, enforces segment-boundary prefix checks, and supports live grant revocation (`revoke()`).
3. **Mandatory Syscall Boundary & `SecretVault` (`INV-03`):**
   - Workers execute in separate OS processes with `env_clear()` and a minimal OS allowlist.
   - Raw LLM provider keys (`OPENAI_API_KEY`, `NVIDIA_API_KEY`, etc.) never enter worker environments, files, or prompts; `SecretVault` injects outbound headers inside `orbitd` and redacts `sk-`, `sk-ant-`, `nvapi-`, `orb_`, `AIza`, and `AKIA` tokens.
   - Worker syscalls (`/v1/chat/completions`, `/v1/llm/chat/completions`, `/v1/tools/*`) require a constant-time-verified daemon worker credential (`ORBIT_TASK_TOKEN` / `worker_secret`) paired with `X-Orbit-Task-Id` and `X-Orbit-Attempt-Epoch` on an active `Running` task.
   - MCP/HTTP tools enforce cryptographic definition pinning ("rug-pull shield") and monotonic dynamic taint tracking (`TaintPolicyBlockedError` on untrusted-to-mutating egress).
4. **Tier 1 & Tier 2 Sandboxing:**
   - Tier 1 OS child-process isolation (`orbit-worker`).
   - Tier 2 Wasmtime/WASI fuel/memory-bounded tool sandbox and hardened OCI container execution (`orbit-sandbox`: `--cap-drop=ALL`, `--read-only`, `--network=none`, `--pids-limit`).

## Threat Model for Untrusted Planning LLMs (`CAP-012`)

Because user prompts or retrieved research artifacts may contain **prompt injections**, the Planning LLM is treated as an **untrusted proposer**:

| Threat | Kernel Mitigation |
| :--- | :--- |
| **Capability Escalation via Plan** | `validate_untrusted_plan` checks every `PlannedTaskSpec.required_capabilities` against the target `AgentSpec.capability_ceiling`; excess grants are rejected (`CAPABILITY_CEILING_EXCEEDED`). |
| **Infinite Replan / Spend Spiral** | Planning and verification calls are pre-reserved against `BudgetHierarchy`; `max_replans` hard-caps replanning depth. |
| **High-Risk Plan Execution** | Plans requesting gated capabilities (e.g., `fs_write`, `net_egress`, external mutations) or exceeding approval thresholds pause in `PausedForApproval` until explicit `orbit approve` / `POST /v1/plans/{id}/approve`. |
| **Cross-Model Data Leakage** | `ContextBuilderService` filters shared artifacts by scope ACLs and only passes declared bounded `ContextBundle` excerpts, never raw system prompts or sibling private state. |
| **Audit Tampering** | Every plan validation, capability allow/deny, revocation, auth denial, and approval is recorded in the tenant-scoped append-only event journal (`EventKind`) with SHA-256 `bundle_digest` export. |

## Supported Versions

| Version | Supported |
|---|---|
| `1.0.x` | Yes |
| `< 1.0` | No (upgrade to `1.0.0`) |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.
Report security issues privately to the repository maintainers with reproduction steps, affected component, and impact assessment. We aim to acknowledge reports within 48 hours.
