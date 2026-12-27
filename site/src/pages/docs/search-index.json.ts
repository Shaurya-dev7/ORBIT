import type { APIRoute } from "astro";
import { ORBIT_ERRORS } from "../../data/errors";

export const prerender = true;

export interface DocsSearchEntry {
  title: string;
  section: string;
  category: "Guide" | "SDK" | "MCP" | "CLI" | "Error";
  url: string;
  summary: string;
  keywords: string;
}

const GUIDE_ENTRIES: DocsSearchEntry[] = [
  {
    title: "ORBIT Documentation Overview",
    section: "Docs Home",
    category: "Guide",
    url: "/docs/",
    summary: "Zero-trust userspace Rust execution kernel (orbitd) overview, SDK tiles, and invariant map.",
    keywords: "overview kernel invariants architecture docs home",
  },
  {
    title: "5-Minute Quickstart & MCP Setup",
    section: "Get Started",
    category: "Guide",
    url: "/docs/quickstart/",
    summary: "Cloud BYOK setup, workspace onboarding, orb_... key minting, and IDE MCP integration.",
    keywords: "quickstart onboarding byok key mcp setup",
  },
  {
    title: "2-Line Gateway Swap",
    section: "Quickstart",
    category: "Guide",
    url: "/docs/quickstart/#gateway-swap",
    summary: "Point OpenAI, Anthropic, or Vercel AI SDK base_url to ORBIT /v1 without rewriting agent logic.",
    keywords: "base_url swap openai anthropic proxy gateway",
  },
  {
    title: "ORBIT Cloud (AES-256-GCM BYOK)",
    section: "Quickstart",
    category: "Guide",
    url: "/docs/quickstart/#cloud-setup",
    summary: "Multi-tenant BYOK vault, prepaid NanoUsd credits ($0 idle), and $0.00 hard stop.",
    keywords: "cloud byok prepaid nanousd vault portal",
  },
  {
    title: "Local Rust Daemon (orbitd)",
    section: "Quickstart",
    category: "Guide",
    url: "/docs/quickstart/#local-setup",
    summary: "Run a single <50 MB Rust binary with SQLite WAL locally for offline or self-hosted dev.",
    keywords: "local orbitd sqlite daemon self-hosted",
  },
  {
    title: "Multi-Provider Routing, Optional Budgets & Key Handoffs",
    section: "Quickstart",
    category: "Guide",
    url: "/docs/quickstart/#routing-handoffs",
    summary: "Optional Unlimited project budgets, N-of-M key pinning, X-Orbit-Project, X-Orbit-Role, and X-Orbit-Context-From handoffs.",
    keywords: "optional budget unlimited pinning role routing x-orbit-project x-orbit-role x-orbit-context-from handoff researcher coder gemini-4-neon gpt-6.2-sol groq",
  },
  {
    title: "Verify First Governed Run",
    section: "Quickstart",
    category: "Guide",
    url: "/docs/quickstart/#verify-run",
    summary: "Test /v1/health and orbit_workspace_status to verify key scope, credits, and traces.",
    keywords: "verify health check test call",
  },
  {
    title: "Python SDK (orbit-sdk)",
    section: "SDKs & Integrations",
    category: "SDK",
    url: "/docs/quickstart/?sdk=python#sdk-tabs",
    summary: "Connect Python agents via OrbitClient or drop-in OpenAI base_url configuration.",
    keywords: "python pip orbit-sdk openai client",
  },
  {
    title: "TypeScript SDK (@orbit-ai/sdk)",
    section: "SDKs & Integrations",
    category: "SDK",
    url: "/docs/quickstart/?sdk=typescript#sdk-tabs",
    summary: "Zero-dependency Node 22+ TypeScript client for ORBIT HTTP Control Plane and streaming.",
    keywords: "typescript ts node npm sdk OrbitClient",
  },
  {
    title: "Rust Core & Protocol",
    section: "SDKs & Integrations",
    category: "SDK",
    url: "/docs/quickstart/?sdk=rust#sdk-tabs",
    summary: "Integrate directly with orbitd HTTP/IPC wire protocol or zero-I/O orbit-core primitives.",
    keywords: "rust cargo orbit-core orbit-protocol orbitd",
  },
  {
    title: "OpenAI & Anthropic Drop-In",
    section: "SDKs & Integrations",
    category: "SDK",
    url: "/docs/quickstart/?sdk=openai#sdk-tabs",
    summary: "Use /v1/responses, /v1/chat/completions, or native Anthropic /v1/messages seamlessly.",
    keywords: "openai anthropic claude responses completions",
  },
  {
    title: "LangGraph & Agent Loops",
    section: "SDKs & Integrations",
    category: "SDK",
    url: "/docs/quickstart/?sdk=langgraph#sdk-tabs",
    summary: "Wrap stateful graph nodes with ORBIT loop detection, checkpoints, and atomic budgets.",
    keywords: "langgraph langchain loop checkpoint agent framework",
  },
  {
    title: "HTTP / cURL Syscall API",
    section: "SDKs & Integrations",
    category: "SDK",
    url: "/docs/quickstart/?sdk=curl#sdk-tabs",
    summary: "Language-neutral JSON API for tasks, state search, effects, and Streamable HTTP MCP.",
    keywords: "curl http rest api openapi",
  },
  {
    title: "24-Provider Adaptive AI Gateway",
    section: "Capabilities",
    category: "Guide",
    url: "/docs/capabilities/#gateway",
    summary: "Peak-EWMA latency/429 health routing, prefix affinity, circuit breakers, and SSE tee streaming.",
    keywords: "gateway 24 providers peak-ewma routing streaming sse",
  },
  {
    title: "Crash Recovery & $0 Replay",
    section: "Capabilities",
    category: "Guide",
    url: "/docs/capabilities/#recovery",
    summary: "Monotonic attempt_epoch fencing (INV-02) and recorded-input deterministic replay.",
    keywords: "crash recovery replay epoch fencing inv-02 hybrid_fork",
  },
  {
    title: "OUTCOME_UNKNOWN Side-Effect Guard",
    section: "Capabilities",
    category: "Guide",
    url: "/docs/capabilities/#effects",
    summary: "Prevents duplicate charges or emails on crash via IN_FLIGHT -> OUTCOME_UNKNOWN reconciliation (INV-05).",
    keywords: "outcome_unknown side effects inv-05 approve reconcile",
  },
  {
    title: "Atomic NanoUsd Budgets",
    section: "Capabilities",
    category: "Guide",
    url: "/docs/capabilities/#budgets",
    summary: "Fleet -> Workflow -> Task pre-reservation enforcing $0.00 overshoot under race contention (INV-04).",
    keywords: "budget nanousd overshoot inv-04 atomic hard stop",
  },
  {
    title: "1-RTT Hybrid Memory & Swarms",
    section: "Capabilities",
    category: "Guide",
    url: "/docs/capabilities/#memory",
    summary: "BM25 + Vector RRF (hydrate_top_k), reversible compaction, and 126-task DRR scheduling in 39 MB RAM.",
    keywords: "memory hybrid search bm25 vector rrf swarm drr",
  },
  {
    title: "Zero-Trust Security & PII Shield",
    section: "Capabilities",
    category: "Guide",
    url: "/docs/capabilities/#security",
    summary: "Bidirectional SSE PII masking, CaMeL QuarantinedReader, bound_params, MCP pinning, and Wasmtime/OCI.",
    keywords: "security pii shield dpdp gdpr hipaa camel quarantine sandbox wasm oci",
  },
  {
    title: "Self-Hosted Enterprise VPC",
    section: "Capabilities & Ops",
    category: "Guide",
    url: "/docs/capabilities/#enterprise",
    summary: "Air-gapped PostgreSQL 17 RLS + S3/RustFS + offline Ed25519 licensing (orbitd --features commercial).",
    keywords: "enterprise vpc ed25519 postgres rls air-gapped",
  },
  {
    title: "Honest Engineering Boundaries",
    section: "Capabilities",
    category: "Guide",
    url: "/docs/capabilities/#boundaries",
    summary: "Clear boundary between deterministic kernel replay and non-deterministic external LLM outputs.",
    keywords: "honest boundaries determinism replay limits",
  },
  {
    title: "Production Gauntlet Benchmarks (6/6 pass^3)",
    section: "Benchmarks",
    category: "Guide",
    url: "/benchmarks/",
    summary: "Verified 6/6 pass^3 Gauntlet scenarios, $0.00 overshoot, 0 duplicate receipts, and 120/120 chaos pass.",
    keywords: "benchmarks gauntlet swarm chaos pass^3 telemetry",
  },
];

const MCP_ENTRIES: DocsSearchEntry[] = [
  {
    title: "Streamable HTTP MCP Server (/api/mcp)",
    section: "Develop with AI (MCP)",
    category: "MCP",
    url: "/docs/quickstart/#mcp-setup",
    summary: "Connect Claude Code, Cursor, Windsurf, or VS Code with Bearer orb_... authentication.",
    keywords: "mcp streamable http claude cursor windsurf vscode",
  },
  {
    title: "orbit_workspace_status",
    section: "MCP Tool",
    category: "MCP",
    url: "/docs/quickstart/#mcp-tools",
    summary: "Returns credit balance (USD), PII guardrails, masked BYOK provider hints, and kernel health.",
    keywords: "mcp tool workspace status credits guardrails byok",
  },
  {
    title: "orbit_list_tasks",
    section: "MCP Tool",
    category: "MCP",
    url: "/docs/quickstart/#mcp-tools",
    summary: "Lists recent tasks scoped strictly to your authenticated tenant workspace.",
    keywords: "mcp tool list tasks tenant status",
  },
  {
    title: "orbit_get_task_trace",
    section: "MCP Tool",
    category: "MCP",
    url: "/docs/quickstart/#mcp-tools",
    summary: "Inspects task FSM state, attempt_epoch, causal event log, and OUTCOME_UNKNOWN effects.",
    keywords: "mcp tool trace epoch events outcome_unknown",
  },
  {
    title: "orbit_steer_task",
    section: "MCP Tool",
    category: "MCP",
    url: "/docs/quickstart/#mcp-tools",
    summary: "Injects a live <system-reminder> steering directive into a running task (Operator+).",
    keywords: "mcp tool steer system-reminder live intervention",
  },
  {
    title: "orbit_search_memory",
    section: "MCP Tool",
    category: "MCP",
    url: "/docs/quickstart/#mcp-tools",
    summary: "Runs 1-RTT hybrid BM25 + Vector RRF shared-memory search in your tenant.",
    keywords: "mcp tool search memory hybrid rrf state",
  },
  {
    title: "orbit_diagnose_error",
    section: "MCP Tool",
    category: "MCP",
    url: "/docs/quickstart/#mcp-tools",
    summary: "Diagnoses any ORBIT error code with root cause, fix steps, and documentation anchor.",
    keywords: "mcp tool diagnose error code troubleshoot",
  },
];

const CLI_ENTRIES: DocsSearchEntry[] = [
  ["orbit up", "Start local orbitd daemon with SQLite WAL and Web Ops Console."],
  ["orbit run", "Submit a task DAG or scripted workflow into the kernel."],
  ["orbit status", "Inspect cluster/daemon health, queue depth, and active leases."],
  ["orbit trace", "Stream or print the causal event journal and cost ledger of a task."],
  ["orbit top", "Live interactive TUI monitoring running tasks, DRR queues, and provider health."],
  ["orbit steer", "Inject a live <system-reminder> directive into an in-flight task."],
  ["orbit replay", "Replay a recorded task deterministically ($0) or hybrid_fork from a step."],
  ["orbit approve", "Reconcile a paused OUTCOME_UNKNOWN side effect after verifying external state."],
].map(([cmd, summary]) => ({
  title: cmd,
  section: "CLI (orbit)",
  category: "CLI" as const,
  url: "/docs/capabilities/#cli",
  summary,
  keywords: `cli command ${cmd} terminal operator`,
}));

export const GET: APIRoute = () => {
  const errorEntries: DocsSearchEntry[] = ORBIT_ERRORS.map((err) => ({
    title: `${err.code} (HTTP ${err.httpStatus})`,
    section: err.category,
    category: "Error",
    url: `/docs/errors/#${err.id}`,
    summary: err.plainEnglish,
    keywords: `${err.code} ${err.httpStatus} ${err.category} ${err.severity} ${err.causes.join(" ")}`,
  }));

  const items: DocsSearchEntry[] = [
    ...GUIDE_ENTRIES,
    ...MCP_ENTRIES.map(({ title, section, category, url, summary, keywords }) => ({
      title,
      section,
      category,
      url,
      summary,
      keywords,
    })),
    ...CLI_ENTRIES,
    ...errorEntries,
  ];

  return new Response(
    JSON.stringify({
      schema_version: "2026-12-v1",
      count: items.length,
      items,
    }),
    {
      headers: {
        "content-type": "application/json; charset=utf-8",
      },
    },
  );
};
