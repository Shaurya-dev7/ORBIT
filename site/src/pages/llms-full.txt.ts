import type { APIRoute } from "astro";
import { CLOUD_PORTAL_URL, CONTACT_EMAIL, LEGAL_ENTITY_NAME, LEGAL_JURISDICTION, SITE_URL } from "../config/site";
import { ORBIT_ERRORS } from "../data/errors";

export const prerender = true;

export const GET: APIRoute = () => {
  const origin = SITE_URL.replace(/\/+$/, "");
  const body = `# Orbit (v1.0.0) — Complete Technical & Commercial Reference

Canonical URL: ${origin}/
Cloud Portal: ${CLOUD_PORTAL_URL}
Contact: ${CONTACT_EMAIL}
Legal Entity: ${LEGAL_ENTITY_NAME} (${LEGAL_JURISDICTION})

## 1. The 6 Kernel Invariants (INV-01 to INV-06)
- INV-01 Durable-First: Every legal task state transition, external effect IN_FLIGHT record, and checkpoint is durably persisted before acknowledgment and emits an append-only causal event.
- INV-02 Fencing (attempt_epoch): Every task dispatch increments a monotonic attempt_epoch; stale writes with epoch < current_epoch are rejected with 409 STALE_EPOCH.
- INV-03 Mandatory Syscall Boundary: All LLM inference and external tool/MCP calls pass through Orbit's gateway boundary with out-of-band capability, budget, taint, and secret-vault enforcement. Raw API keys never enter worker env vars, files, or prompts.
- INV-04 Atomic Zero-Overshoot Budgets: Nested Fleet -> Workflow -> Agent/Task budgets in integer NanoUsd use atomic pre-reservation before dispatch and settle/refund actual cost on completion ($0.00 overshoot under concurrent races).
- INV-05 No Blind Retry on OUTCOME_UNKNOWN: If a worker crashes while an external side effect is IN_FLIGHT, its ledger state becomes OUTCOME_UNKNOWN and transitions to PAUSED for explicit human reconciliation.
- INV-06 Capability Attenuation: Default-deny agents; child tasks satisfy child_caps subseteq parent_caps.

## 2. Verified v1.0.0 Benchmark Proof (pass^3 Production Gauntlet)
- Reliability (pass^3 across 3 consecutive trials): 6/6 scenarios passed on Orbit v1.0.0 vs 0/6 on unmanaged Python.
- External Side-Effect Duplicate Receipts: 0 on Orbit vs 2 on unmanaged Python.
- Concurrent Budget Overshoot: $0.00 on Orbit vs $0.0150 on unmanaged Python.
- Security Layers Enforced: 4/4 active (SecretVault boundary-aware redaction, PII Shield, CaMeL QuarantinedReader + bound_params, Wasmtime/OCI sandboxing).
- Tool Discovery Efficiency: 1 BM25 capability-filtered hit vs 4 unfiltered tool hits.
- Linux CI Matrix: 5/5 workflows green (ci.yml, postgres-ci.yml, s3-ci.yml, sandbox-ci.yml, web-ci.yml).

## 3. Prepaid NanoUsd Metering Schedule
- Gateway LLM Call Routing: $0.50 per 1,000 calls (500,000 NanoUsd / call)
- Durable Step / Checkpoint: $1.50 per 1,000 steps (1,500,000 NanoUsd / step)
- Security Check (PII / AtomicClaims / QuarantinedReader): $2.50 per 1,000 checks (2,500,000 NanoUsd / check)
- Sandbox Execution (Wasmtime / OCI): $0.001 per execution (1,000,000 NanoUsd / exec)
- Hard Stop: 402 TENANT_CREDITS_EXHAUSTED at $0.00 balance.

## 4. PII Shield & SecretVault Placeholders
- Supported redaction tokens: [AADHAAR_REDACTED], [PAN_REDACTED], [CARD_REDACTED], [EMAIL_REDACTED], [REDACTED_KEY].
- BYOK credentials encrypted at rest using AES-256-GCM with per-tenant Additional Authenticated Data (AAD).
- Self-hosted Enterprise VPC licensing uses offline, zero-phone-home Ed25519 signatures (24-hour renewal grace, anti-clock-rollback watermark, No Data Hostage read/export guarantee).

## 5. Legal, Tax & Subprocessor Governance
- GST Classification: SAC 998315 (IT infrastructure & cloud hosting services).
- Payment Gateways: Razorpay (INR packs: ₹2,000 / ₹8,000 / ₹40,000) and Dodo Payments Merchant of Record (USD packs: $25 / $100 / $500).
- Refund Policy: 100% refund on unused packs within 7 calendar days; 2-day metering dispute window; 5-7 business day settlement.
- Authorized Subprocessors (5): Cloudflare (edge), Oracle Cloud Infrastructure (compute/storage), Neon Auth (identity), Razorpay (INR), Dodo Payments (USD MoR).
- Legal Directory: ${origin}/about/, ${origin}/terms/, ${origin}/privacy/, ${origin}/refund-policy/, ${origin}/shipping-policy/, ${origin}/aup/, ${origin}/dpa/, ${origin}/subprocessors/, ${origin}/eula/, ${origin}/.well-known/security.txt.
- Developer Hub: ${origin}/docs/, ${origin}/docs/quickstart/, ${origin}/docs/capabilities/, ${origin}/docs/errors/, ${origin}/docs/errors.json, ${origin}/blogs/, ${origin}/blogs/crash-safe-agents-outcome-unknown/, ${origin}/blogs/126-agents-in-39mb-rust-kernel/, ${origin}/rss.xml, ${origin}/status/, ${origin}/changelog/.

## 6. Streamable HTTP MCP Server (POST /v1/mcp & /api/mcp)
- Authentication: Authorization: Bearer orb_... (or X-Orbit-Api-Key).
- 6 Tenant-Scoped Tools: orbit_workspace_status, orbit_list_tasks, orbit_get_task_trace, orbit_steer_task, orbit_search_memory, orbit_diagnose_error.
- Resources: orbit://docs/quickstart, orbit://docs/errors.

## 7. Routing, Optional Budgets, Smart Goal Runner & Context Handoffs
- Optional Project Budgets: Project daily spend caps default to \`null\` (Unlimited) and can be cleared anytime while prepaid credit wallets and loop circuit breakers remain active.
- Project-Locked Keys (\`orb_proj_...\`) vs Global Workspace Keys (\`orb_ws_...\`): Project-locked keys are the safe default (encrypted at rest, half-hidden on screen, copy-on-demand via \`/reveal\`, zero extra headers, strict \`403 PROJECT_SCOPE_MISMATCH\` isolation); Global Workspace Keys pass \`X-Orbit-Project: <slug>\`.
- Smart Goal Runner (\`POST /v1/goals\`, \`GET /v1/goals\`, \`GET /v1/goals/{goal_id}\`, \`orbit run-goal\`): Specialist agents carry optional Role Cards (\`description\`, \`skills\`, \`input_schema\`, \`output_schema\`). Complexity Short-Circuit routes single-domain goals to \`SingleAgentFastPath\` (zero planner overhead) and multi-domain goals to \`MultiAgentDag\` with idempotent \`_orbit_context\` edge injection (>8 KiB artifact offload + monotonic \`TaintState::join()\`).
- N-of-M Key Pinning & Role Routing: Pin N of M workspace keys per project and target keys via \`X-Orbit-Role: researcher / coder\` or \`@key-alias/model\`.
- Key 1 -> Key 2 Context Handoff: Read \`x-orbit-run-id\` from Call 1 and send \`X-Orbit-Context-From: <run_id>\` on Call 2 (compact \`<orbit-handoff>\` injection, \`orbit://artifact/<sha256>\` offload > 8 KiB, preserved KV-cache prefix, and monotonic taint carryover). Project logs are scoped via \`GET /v1/tenants/{tenant_id}/projects/{project_id}/logs\`.

## 8. Complete Error Code Quick-Fix Table (${ORBIT_ERRORS.length} Errors)
${ORBIT_ERRORS.map((err) => `- ${err.code} (HTTP ${err.httpStatus}): ${err.plainEnglish} Fix: ${err.humanFixSteps[0] ?? ""} [${origin}/docs/errors/#${err.id}]`).join("\n")}
`;

  return new Response(body, {
    headers: {
      "content-type": "text/plain; charset=utf-8",
    },
  });
};
