export type SchemaEntityType =
  | "SoftwareApplication"
  | "Product"
  | "Dataset"
  | "TechArticle"
  | "HowTo"
  | "BlogPosting"
  | "FAQPage"
  | "ContactPage"
  | "AboutPage"
  | "CollectionPage"
  | "WebPage";

export interface SeoRouteEntry {
  path: string;
  primaryKeyword: string;
  secondaryKeywords: string[];
  title: string;
  description: string;
  h1: string;
  schemaTypes: SchemaEntityType[];
  lastModified: string;
  pillarParent: string;
  relatedRoutes: Array<{ path: string; anchorText: string }>;
}

export const SEO_REGISTRY: Record<string, SeoRouteEntry> = {
  "/": {
    path: "/",
    primaryKeyword: "deterministic execution kernel for AI agents",
    secondaryKeywords: [
      "rust AI agent runtime",
      "crash-safe agent orchestration",
      "atomic NanoUsd agent budgets",
      "zero-trust LLM gateway",
    ],
    title: "Deterministic Execution Kernel for AI Agents | ORBIT",
    description:
      "ORBIT v1.0.0 is a Rust execution kernel enforcing durable fencing, $0.00 budget overshoot, 120/120 SIGKILL recovery, and 24-provider routing.",
    h1: "Deterministic Execution Kernel for Production AI Agents",
    schemaTypes: ["SoftwareApplication", "FAQPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [
      { path: "/benchmarks/", anchorText: "pass^3 Production Gauntlet benchmarks" },
      { path: "/pricing/", anchorText: "Prepaid NanoUsd metering & VPC pricing" },
      { path: "/docs/quickstart/", anchorText: "5-minute Quickstart & MCP setup" },
    ],
  },
  "/pricing/": {
    path: "/pricing/",
    primaryKeyword: "AI agent gateway pricing NanoUsd",
    secondaryKeywords: [
      "BYOK LLM gateway cost",
      "prepaid AI agent credits INR USD",
      "self-hosted enterprise VPC licensing",
      "zero overshoot AI spend cap",
    ],
    title: "AI Agent Gateway Pricing & NanoUsd Metering | ORBIT",
    description:
      "Transparent prepaid NanoUsd pricing: $0.50/1K BYOK calls, $25/$100/$500 USD & ₹2,000/₹8,000/₹40,000 INR packs, and offline Enterprise VPC licenses.",
    h1: "Transparent Prepaid NanoUsd Pricing",
    schemaTypes: ["Product", "FAQPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [
      { path: "/benchmarks/", anchorText: "Verified $0.00 budget overshoot proof" },
      { path: "/refund-policy/", anchorText: "7-day unused credit pack refunds" },
      { path: "/contact/", anchorText: "Request a 14-day Enterprise VPC pilot" },
    ],
  },
  "/benchmarks/": {
    path: "/benchmarks/",
    primaryKeyword: "AI agent crash recovery benchmarks pass3",
    secondaryKeywords: [
      "SIGKILL agent failover latency",
      "unmanaged Python vs Rust agent kernel",
      "SQLite WAL agent throughput",
      "39.18 MB RSS agent runtime",
    ],
    title: "AI Agent Crash Recovery Benchmarks (pass^3) | ORBIT",
    description:
      "Reproducible ORBIT v1.0.0 benchmarks: 6/6 pass^3 Gauntlet vs 0/6 unmanaged Python, 120/120 SIGKILL recoveries (105.5ms p50), and 39.18 MB RSS.",
    h1: "Reproducible pass^3 Production Gauntlet Benchmarks",
    schemaTypes: ["Dataset", "FAQPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [
      { path: "/docs/capabilities/", anchorText: "INV-01 to INV-06 kernel invariants" },
      { path: "/blogs/126-agents-in-39mb-rust-kernel/", anchorText: "126 agents in 39.18 MB RSS deep dive" },
    ],
  },
  "/use-cases/": {
    path: "/use-cases/",
    primaryKeyword: "production AI agent use cases governance",
    secondaryKeywords: [
      "financial checkout agent fencing",
      "DPDP GDPR HIPAA healthcare agents",
      "multi-agent swarm fair-share scheduling",
      "MCP tool schema drift protection",
    ],
    title: "Production AI Agent Use Cases & Governance | ORBIT",
    description:
      "Four governed AI agent workloads: checkout OUTCOME_UNKNOWN fencing, DPDP/GDPR/HIPAA PII masking, DRR multi-agent swarms, and MCP tool pinning.",
    h1: "Production Workloads Governed by the Kernel",
    schemaTypes: ["CollectionPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [
      { path: "/compliance/", anchorText: "4-layer security & compliance architecture" },
      { path: "/benchmarks/", anchorText: "Gauntlet verification proofs" },
    ],
  },
  "/compliance/": {
    path: "/compliance/",
    primaryKeyword: "AI agent security compliance DPDP GDPR HIPAA",
    secondaryKeywords: [
      "bidirectional PII tokenization LLM",
      "AES-256-GCM BYOK secret vault",
      "air-gapped Ed25519 agent license",
      "MCP SHA-256 tool pinning",
    ],
    title: "AI Agent Security & Compliance (DPDP/GDPR) | ORBIT",
    description:
      "ORBIT enforces 4 security layers: AES-256-GCM SecretVault, DPDP/GDPR/HIPAA PII Shield, CaMeL taint isolation, and Wasmtime/OCI sandboxing.",
    h1: "4-Layer Security & Compliance Architecture",
    schemaTypes: ["TechArticle", "FAQPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [
      { path: "/dpa/", anchorText: "Data Processing Addendum (DPDP/GDPR)" },
      { path: "/subprocessors/", anchorText: "5 authorized subprocessors" },
    ],
  },
  "/docs/": {
    path: "/docs/",
    primaryKeyword: "ORBIT v1.0.0 developer documentation",
    secondaryKeywords: [
      "orbitd HTTP v1 API reference",
      "AI agent kernel invariants INV-01 INV-06",
      "Streamable HTTP MCP server docs",
    ],
    title: "Developer Documentation & Kernel Reference | ORBIT",
    description:
      "Complete ORBIT v1.0.0 documentation: 5-minute quickstart, 24-provider gateway, INV-01 to INV-06 invariants, MCP server, and 75+ error codes.",
    h1: "ORBIT v1.0.0 Developer Documentation",
    schemaTypes: ["TechArticle", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [
      { path: "/docs/quickstart/", anchorText: "5-minute Quickstart & MCP setup" },
      { path: "/docs/capabilities/", anchorText: "Architecture & capability reference" },
      { path: "/docs/errors/", anchorText: "Searchable error code encyclopedia" },
    ],
  },
  "/docs/quickstart/": {
    path: "/docs/quickstart/",
    primaryKeyword: "ORBIT quickstart MCP server setup",
    secondaryKeywords: [
      "project-locked orb_proj API key",
      "Claude Cursor Windsurf MCP config",
      "OpenAI-compatible base_url gateway",
    ],
    title: "5-Minute Quickstart & MCP Server Setup | ORBIT",
    description:
      "Run your first governed LLM call in 5 minutes using project-locked orb_proj_ keys, BYOK vault encryption, and Streamable HTTP MCP.",
    h1: "5-Minute Quickstart & MCP Setup",
    schemaTypes: ["HowTo", "FAQPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/docs/",
    relatedRoutes: [
      { path: "/docs/capabilities/", anchorText: "Full architecture & invariants" },
      { path: "/docs/errors/", anchorText: "Error troubleshooting encyclopedia" },
    ],
  },
  "/docs/capabilities/": {
    path: "/docs/capabilities/",
    primaryKeyword: "AI agent kernel capabilities invariants",
    secondaryKeywords: [
      "24-provider LLM gateway routing",
      "OUTCOME_UNKNOWN crash reconciliation",
      "Key 1 to Key 2 context handoff",
      "Wasmtime OCI agent sandbox",
    ],
    title: "Kernel Capabilities & 6 Invariants | ORBIT",
    description:
      "Architecture reference for ORBIT v1.0.0: 24-provider routing, Smart Goal Runner, INV-01 to INV-06, PII Shield, and honest reliability boundaries.",
    h1: "ORBIT Capabilities & Reliability Boundaries",
    schemaTypes: ["TechArticle", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/docs/",
    relatedRoutes: [
      { path: "/benchmarks/", anchorText: "pass^3 Gauntlet benchmark proofs" },
      { path: "/docs/errors/", anchorText: "Error code reference" },
    ],
  },
  "/docs/errors/": {
    path: "/docs/errors/",
    primaryKeyword: "ORBIT error code encyclopedia troubleshooting",
    secondaryKeywords: [
      "PROVIDER_KEY_MISSING fix",
      "STALE_EPOCH 409 fencing",
      "TENANT_CREDITS_EXHAUSTED 402",
      "VELOCITY_WATCHDOG_TRIPPED",
    ],
    title: "Error Code Encyclopedia & Fix Prompts | ORBIT",
    description:
      "Searchable ORBIT error catalog covering HTTP 401/402/403/409/422 codes, root causes, human fix steps, and copyable AI diagnostic prompts.",
    h1: "ORBIT Error Code Encyclopedia",
    schemaTypes: ["TechArticle", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/docs/",
    relatedRoutes: [
      { path: "/docs/quickstart/", anchorText: "Quickstart & auth configuration" },
      { path: "/status/", anchorText: "Live system operational status" },
    ],
  },
  "/blogs/": {
    path: "/blogs/",
    primaryKeyword: "ORBIT engineering blog AI agent updates",
    secondaryKeywords: [
      "autonomous agent crash safety articles",
      "AI loop self-healing engineering notes",
      "Rust kernel performance blog",
    ],
    title: "Engineering Blog & Latest Updates | ORBIT",
    description:
      "Deep technical notes from ORBIT: OUTCOME_UNKNOWN reconciliation, 4-tier loop self-healing, NanoUsd budgets, and 126 agents in 39.18 MB RSS.",
    h1: "Resources & Engineering Updates",
    schemaTypes: ["CollectionPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [
      { path: "/benchmarks/", anchorText: "Reproducible v1.0.0 benchmarks" },
      { path: "/changelog/", anchorText: "Release changelog timeline" },
    ],
  },
  "/blogs/crash-safe-agents-outcome-unknown/": {
    path: "/blogs/crash-safe-agents-outcome-unknown/",
    primaryKeyword: "OUTCOME_UNKNOWN crash-safe AI agents",
    secondaryKeywords: [
      "prevent duplicate agent side effects",
      "attempt_epoch monotonic fencing",
      "durable-first agent ledger",
    ],
    title: "Crash-Safe Agents & OUTCOME_UNKNOWN | ORBIT",
    description:
      "How ORBIT eliminates duplicate charges after mid-flight SIGKILL crashes using IN_FLIGHT effect ledgers, monotonic fencing, and human reconciliation.",
    h1: "Crash-Safe Agents and the OUTCOME_UNKNOWN State",
    schemaTypes: ["BlogPosting", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/blogs/",
    relatedRoutes: [
      { path: "/benchmarks/", anchorText: "120/120 SIGKILL recovery benchmarks" },
      { path: "/docs/capabilities/", anchorText: "INV-05 reliability guarantee" },
    ],
  },
  "/blogs/four-tier-self-healing-agent-loops/": {
    path: "/blogs/four-tier-self-healing-agent-loops/",
    primaryKeyword: "4-tier self-healing AI agent loops",
    secondaryKeywords: [
      "stop runaway LLM retry loops",
      "velocity watchdog circuit breaker",
      "oscillating agent nudge recovery",
    ],
    title: "4-Tier Self-Healing Agent Loops | ORBIT",
    description:
      "How ORBIT detects identical bursts, nudges oscillating agents, fails over degraded providers, and pauses runaway spirals before credits burn.",
    h1: "Four-Tier Self-Healing for Runaway Agent Loops",
    schemaTypes: ["BlogPosting", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/blogs/",
    relatedRoutes: [
      { path: "/docs/errors/", anchorText: "VELOCITY_WATCHDOG_TRIPPED reference" },
      { path: "/pricing/", anchorText: "Hard-stop prepaid NanoUsd wallets" },
    ],
  },
  "/blogs/zero-overshoot-nanousd-budgets-24-provider-gateway/": {
    path: "/blogs/zero-overshoot-nanousd-budgets-24-provider-gateway/",
    primaryKeyword: "zero-overshoot NanoUsd LLM gateway",
    secondaryKeywords: [
      "atomic integer AI budget reservation",
      "concurrent agent spend race condition",
      "multi-provider BYOK routing",
    ],
    title: "Zero-Overshoot NanoUsd Budgets | ORBIT",
    description:
      "Why floating-point billing fails under concurrent agent bursts and how ORBIT achieves $0.00 overshoot with integer NanoUsd pre-reservation.",
    h1: "Zero-Overshoot NanoUsd Budgets Across 24 Providers",
    schemaTypes: ["BlogPosting", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/blogs/",
    relatedRoutes: [
      { path: "/pricing/", anchorText: "Prepaid NanoUsd rate schedule" },
      { path: "/benchmarks/", anchorText: "$0.00 vs $0.0150 overshoot proof" },
    ],
  },
  "/blogs/zero-trust-agent-security-taint-mcp-pinning/": {
    path: "/blogs/zero-trust-agent-security-taint-mcp-pinning/",
    primaryKeyword: "zero-trust AI agent security taint MCP pinning",
    secondaryKeywords: [
      "CaMeL QuarantinedReader prompt injection",
      "MCP schema drift rug-pull protection",
      "boundary-aware secret redaction",
    ],
    title: "Zero-Trust Agent Security & MCP Pinning | ORBIT",
    description:
      "Defending autonomous agents against prompt injection, rug-pull MCP drift, and credential leaks with SHA-256 pinning and CaMeL taint tracking.",
    h1: "Zero-Trust Agent Security: Taint Tracking & MCP Pinning",
    schemaTypes: ["BlogPosting", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/blogs/",
    relatedRoutes: [
      { path: "/compliance/", anchorText: "4-layer security architecture" },
      { path: "/use-cases/", anchorText: "Enterprise tool & MCP governance" },
    ],
  },
  "/blogs/126-agents-in-39mb-rust-kernel/": {
    path: "/blogs/126-agents-in-39mb-rust-kernel/",
    primaryKeyword: "126 AI agents in 39.18 MB Rust kernel",
    secondaryKeywords: [
      "warm multiplexed agent worker pool",
      "42x faster agent cold start",
      "SQLite WAL 12999 reads per second",
    ],
    title: "126 Agents in 39.18 MB Rust Kernel | ORBIT",
    description:
      "Engineering breakdown of how ORBIT runs 126 concurrent agents in 39.18 MB RSS with 57.8ms warm worker latency and 12,999 SQLite reads/sec.",
    h1: "126 Concurrent Agents in a 39.18 MB Rust Kernel",
    schemaTypes: ["BlogPosting", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/blogs/",
    relatedRoutes: [
      { path: "/benchmarks/", anchorText: "Full hardware & CI benchmark suite" },
    ],
  },
  "/status/": {
    path: "/status/",
    primaryKeyword: "ORBIT system status uptime",
    secondaryKeywords: ["orbitd gateway operational health", "ORBIT control plane status"],
    title: "System Status & Operational Health | ORBIT",
    description:
      "Live operational status for the ORBIT Rust kernel, 24-provider gateway, Cloud authentication, and prepaid billing webhooks.",
    h1: "System Status",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [{ path: "/changelog/", anchorText: "Release changelog" }],
  },
  "/changelog/": {
    path: "/changelog/",
    primaryKeyword: "ORBIT changelog release notes",
    secondaryKeywords: ["ORBIT v1.0.0 release timeline", "ORBIT v1.1 updates"],
    title: "Release Changelog & Milestones | ORBIT",
    description:
      "Release history for ORBIT v1.0.0, v1.1, and Cloud & Enterprise Platform milestones including Smart Goal Runner and MCP governance.",
    h1: "Changelog",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [{ path: "/blogs/", anchorText: "Engineering updates" }],
  },
  "/about/": {
    path: "/about/",
    primaryKeyword: "about ORBIT Systems merchant identity",
    secondaryKeywords: ["ORBIT Systems legal entity GST SAC 998315"],
    title: "About & Merchant Identity | ORBIT",
    description:
      "Corporate identity, registered address, GST SAC 998315 classification, support SLA, and Grievance Officer contact for ORBIT Systems.",
    h1: "About ORBIT Systems",
    schemaTypes: ["AboutPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [{ path: "/contact/", anchorText: "Contact engineering & sales" }],
  },
  "/contact/": {
    path: "/contact/",
    primaryKeyword: "contact ORBIT enterprise VPC pilot",
    secondaryKeywords: ["14-day VPC agent pilot", "ORBIT engineering support"],
    title: "Contact & 14-Day Enterprise Pilot | ORBIT",
    description:
      "Request a 14-day Enterprise VPC pilot, volume pricing, or technical onboarding with ORBIT engineering (<24h Mon–Sat IST SLA).",
    h1: "Contact & 14-Day VPC Pilot",
    schemaTypes: ["ContactPage", "WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/",
    relatedRoutes: [{ path: "/pricing/", anchorText: "Compare Cloud & VPC plans" }],
  },
  "/privacy/": {
    path: "/privacy/",
    primaryKeyword: "ORBIT privacy policy DPDP GDPR",
    secondaryKeywords: ["ORBIT Grievance Officer data rights"],
    title: "Privacy Policy (DPDP & GDPR) | ORBIT",
    description:
      "Privacy policy covering DPDP Act 2023/2025, GDPR, CCPA data minimization, zero training on customer prompts, and deletion rights.",
    h1: "Privacy Policy",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/about/",
    relatedRoutes: [{ path: "/dpa/", anchorText: "Data Processing Addendum" }],
  },
  "/terms/": {
    path: "/terms/",
    primaryKeyword: "ORBIT terms of service BYOK",
    secondaryKeywords: ["ORBIT prepaid NanoUsd terms"],
    title: "Terms of Service | ORBIT",
    description:
      "Terms governing ORBIT Cloud prepaid NanoUsd wallets, mandatory BYOK encryption, $0.00 hard stop, and INV-01 to INV-06 runtime rules.",
    h1: "Terms of Service",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/about/",
    relatedRoutes: [{ path: "/refund-policy/", anchorText: "Refund & Cancellation Policy" }],
  },
  "/refund-policy/": {
    path: "/refund-policy/",
    primaryKeyword: "ORBIT refund cancellation policy",
    secondaryKeywords: ["7-day unused credit pack refund"],
    title: "Refund & Cancellation Policy | ORBIT",
    description:
      "100% refund on unused prepaid credit packs within 7 calendar days, 2-day metering dispute window, and 5–7 business day settlement.",
    h1: "Refund & Cancellation Policy",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/about/",
    relatedRoutes: [{ path: "/pricing/", anchorText: "Prepaid credit packs" }],
  },
  "/shipping-policy/": {
    path: "/shipping-policy/",
    primaryKeyword: "ORBIT digital delivery provisioning policy",
    secondaryKeywords: ["instant prepaid credit provisioning"],
    title: "Digital Delivery Policy | ORBIT",
    description:
      "Instant digital provisioning of ORBIT Cloud prepaid credits (<60 seconds) and offline Ed25519 Enterprise VPC license keys.",
    h1: "Digital Delivery Policy",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/about/",
    relatedRoutes: [{ path: "/pricing/", anchorText: "View credit packs" }],
  },
  "/aup/": {
    path: "/aup/",
    primaryKeyword: "ORBIT acceptable use policy",
    secondaryKeywords: ["AI agent sandbox fairness policy"],
    title: "Acceptable Use Policy | ORBIT",
    description:
      "Acceptable use guidelines for ORBIT Cloud and self-hosted deployments, prohibiting abuse, autonomous attacks, and sandbox circumvention.",
    h1: "Acceptable Use Policy",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/about/",
    relatedRoutes: [{ path: "/terms/", anchorText: "Terms of Service" }],
  },
  "/dpa/": {
    path: "/dpa/",
    primaryKeyword: "ORBIT data processing addendum DPA",
    secondaryKeywords: ["GDPR Article 28 AI processor terms"],
    title: "Data Processing Addendum | ORBIT",
    description:
      "DPDP Act and GDPR Article 28 Data Processing Addendum including Standard Contractual Clauses and 72-hour breach notification.",
    h1: "Data Processing Addendum",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/about/",
    relatedRoutes: [{ path: "/subprocessors/", anchorText: "Authorized subprocessors list" }],
  },
  "/subprocessors/": {
    path: "/subprocessors/",
    primaryKeyword: "ORBIT authorized subprocessors list",
    secondaryKeywords: ["Cloudflare OCI Neon Razorpay Dodo"],
    title: "Authorized Subprocessors | ORBIT",
    description:
      "Directory of ORBIT's 5 authorized subprocessors: Cloudflare, Oracle Cloud Infrastructure, Neon Auth, Razorpay, and Dodo Payments.",
    h1: "Authorized Subprocessors",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/about/",
    relatedRoutes: [{ path: "/dpa/", anchorText: "Data Processing Addendum" }],
  },
  "/eula/": {
    path: "/eula/",
    primaryKeyword: "ORBIT enterprise EULA self-hosted",
    secondaryKeywords: ["offline Ed25519 No Data Hostage"],
    title: "Enterprise Software EULA | ORBIT",
    description:
      "Commercial license agreement for self-hosted ORBIT Enterprise VPC binaries: offline Ed25519 keys, 24h grace, and No Data Hostage export.",
    h1: "Enterprise EULA",
    schemaTypes: ["WebPage"],
    lastModified: "2026-12-29",
    pillarParent: "/about/",
    relatedRoutes: [{ path: "/contact/", anchorText: "Request VPC evaluation license" }],
  },
};
