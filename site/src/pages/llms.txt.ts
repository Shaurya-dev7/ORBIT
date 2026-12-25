import type { APIRoute } from "astro";
import { CLOUD_PORTAL_URL, CONTACT_EMAIL, SITE_URL } from "../config/site";

export const prerender = true;

export const GET: APIRoute = () => {
  const origin = SITE_URL.replace(/\/+$/, "");
  const body = `# Orbit (v1.0.0) — Deterministic Execution Kernel for Production AI Agents

> Orbit is a Rust execution kernel (\`orbitd\`) that enforces durable checkpoints, atomic \`NanoUsd\` prepaid budgets, streaming PII redaction, and cross-provider LLM routing across Python, TypeScript, and HTTP/JSON agents.

## Canonical Pages
- [Home](${origin}/): Architecture overview, 6 kernel invariants (\`INV-01\`–\`INV-06\`), and quickstart SDKs.
- [Developer Docs](${origin}/docs/): Overview & capability map across ORBIT v1.0.0.
- [5-Min Quickstart & MCP](${origin}/docs/quickstart/): Cloud onboarding, unique orb_... key minting, and Streamable HTTP MCP setup.
- [Architecture Reference](${origin}/docs/capabilities/): 24-provider gateway, crash recovery, hybrid memory, PII Shield, and sandboxes.
- [Error Encyclopedia](${origin}/docs/errors/): Searchable 53-error troubleshooting catalog with AI Fix Prompts.
- [Machine Error Index](${origin}/docs/errors.json): Structured JSON error catalog for coding assistants and MCP tools.
- [Engineering Blogs](${origin}/blogs/): 4 technical deep dives on \`OUTCOME_UNKNOWN\` crash safety, 4-tier semantic loop healing, \`NanoUsd\` budgets, and zero-trust security.
- [Crash-Safe Agents & OUTCOME_UNKNOWN](${origin}/blogs/crash-safe-agents-outcome-unknown/): \`INV-01\`, \`INV-02\` epoch fencing, \`INV-05\` side-effect reconciliation, and 120-scenario SIGKILL recovery.
- [4-Tier Self-Healing Agent Loops](${origin}/blogs/four-tier-self-healing-agent-loops/): SimHash fuzzy loop radar, 4-tier escalation, and live \`orbit steer\`.
- [Zero-Overshoot NanoUsd Budgets & 24-Provider Gateway](${origin}/blogs/zero-overshoot-nanousd-budgets-24-provider-gateway/): \`INV-04\` atomic pre-reservation, RPM/TPM shaping, and TTFT/TPOT sticky routing.
- [Zero-Trust Agent Security](${origin}/blogs/zero-trust-agent-security-taint-mcp-pinning/): \`SecretVault\`, dynamic taint lattice, MCP SHA-256 pinning, and Wasm/OCI sandboxes.
- [RSS 2.0 Feed](${origin}/rss.xml): Engineering Blog syndication feed.
- [System Status](${origin}/status/): Live operational status for ORBIT Kernel, 24-Provider Gateway, Cloud Auth, and Billing.
- [Changelog](${origin}/changelog/): Release timeline for v1.0.0, v1.1, and Cloud & Enterprise Platform milestones.
- [Benchmarks](${origin}/benchmarks/): Reproducible \`pass^3\` Production Gauntlet results (\`6/6\` Orbit vs \`0/6\` unmanaged Python) and 5/5 Linux CI workflows.
- [Pricing](${origin}/pricing/): Transparent prepaid \`NanoUsd\` metering, BYOK vs managed tiers, and self-hosted Enterprise VPC licensing.
- [Security & Compliance](${origin}/compliance/): 4-layer security architecture, \`[AADHAAR_REDACTED]\` / \`[PAN_REDACTED]\` / \`[CARD_REDACTED]\` / \`[EMAIL_REDACTED]\` PII shielding, and Ed25519 air-gapped licensing.
- [Contact & 14-Day Pilot](${origin}/contact/): Request a 14-day Enterprise VPC pilot or contact engineering at ${CONTACT_EMAIL}.
- [Cloud Portal](${CLOUD_PORTAL_URL}): Self-serve prepaid workspace and BYOK vault.

## Legal, Billing & Trust Center
- [About & Merchant Identity](${origin}/about/): Legal entity, registered address, GST SAC 998315, and support SLA.
- [Terms of Service](${origin}/terms/): Mandatory BYOK, prepaid NanoUsd metering, $0.00 hard stop, and INV-01 to INV-06.
- [Privacy Policy](${origin}/privacy/): DPDP Act 2023/2025, GDPR, CCPA, data minimization, and Grievance Officer.
- [Refund & Cancellation Policy](${origin}/refund-policy/): 7-day unused pack refunds, 2-day dispute window, 5-7 business day settlement.
- [Digital Delivery Policy](${origin}/shipping-policy/): Instant prepaid credit provisioning (<60s) and offline Ed25519 keys.
- [Acceptable Use Policy](${origin}/aup/): Prohibited abuse, autonomous cyberattacks, and sandbox fairness.
- [Data Processing Addendum](${origin}/dpa/): DPDP & GDPR Art. 28 processor terms, SCCs, and 72h breach notice.
- [Subprocessors](${origin}/subprocessors/): 5 authorized subprocessors (Cloudflare, OCI, Neon Auth, Razorpay, Dodo Payments).
- [Enterprise EULA](${origin}/eula/): Self-hosted commercial binary terms, 24h grace, and No Data Hostage policy.
- [security.txt](${origin}/.well-known/security.txt): RFC 9116 vulnerability disclosure contact.

## Full Technical Specification
- [llms-full.txt](${origin}/llms-full.txt): Complete kernel invariants, pricing schedule, security layers, and verified benchmark numbers.
`;

  return new Response(body, {
    headers: {
      "content-type": "text/plain; charset=utf-8",
    },
  });
};
