export type BlogCategory = "Architecture" | "Runtime" | "Gateway" | "Security";

export interface BlogSection {
  id: string;
  heading: string;
  paragraphs: string[];
  codeTitle?: string;
  code?: string;
  table?: {
    headers: string[];
    rows: string[][];
  };
}

export interface BlogPost {
  slug: string;
  title: string;
  seoTitle: string;
  description: string;
  summary: string;
  category: BlogCategory;
  pubDate: string;
  readingTime: string;
  image: string;
  imageAlt: string;
  invariants: string[];
  sections: BlogSection[];
}

export const BLOG_CATEGORIES: BlogCategory[] = [
  "Architecture",
  "Runtime",
  "Gateway",
  "Security",
];

export const BLOG_POSTS: BlogPost[] = [
  {
    slug: "crash-safe-agents-outcome-unknown",
    title: "Why Blind Retries Double-Charge: Designing OUTCOME_UNKNOWN and $0 Replay for AI Agents",
    seoTitle: "OUTCOME_UNKNOWN & $0 Replay for AI Agents — ORBIT",
    description:
      "How ORBIT uses durable SQLite WAL / PostgreSQL checkpoints, monotonic attempt_epoch fencing, and OUTCOME_UNKNOWN reconciliation to stop duplicate side effects.",
    summary:
      "Most agent frameworks treat crashes like stateless HTTP errors and blindly retry from step zero. Here is how ORBIT's Rust kernel separates idempotent LLM replay ($0) from irreversible side-effect reconciliation.",
    category: "Architecture",
    pubDate: "2026-12-20",
    readingTime: "6 min read",
    image: "/assets/orbit-cinematic/feature-crash-recovery.webp",
    imageAlt: "Precision metallic checkpoint bridge with glowing amber epoch-fencing ring",
    invariants: ["INV-01 Durable-First", "INV-02 Epoch Fencing", "INV-05 No Blind Retry"],
    sections: [
      {
        id: "the-blind-retry-bug",
        heading: "1. The Blind-Retry Trap in Agent Loops",
        paragraphs: [
          "When a Python or TypeScript agent worker receives a SIGKILL or drops a socket mid-tool-call, the calling orchestrator only knows the worker disappeared. If the tool was an HTTP POST to Stripe, Slack, or a database write, the remote server may have already committed the mutation before the response packet reached your worker.",
          "Retrying that step automatically—as most workflow wrappers do—creates silent duplicate charges and duplicate customer messages. In our v1.0.0 Production Gauntlet, unmanaged Python agents produced 2 duplicate external receipts under simulated mid-flight crashes, while ORBIT produced 0.",
        ],
      },
      {
        id: "two-phase-effect-ledger",
        heading: "2. Two-Phase Effect Ledger & OUTCOME_UNKNOWN (INV-01 & INV-05)",
        paragraphs: [
          "Before any external side effect leaves ORBIT's syscall boundary, orbitd persists an IN_FLIGHT record to SQLite WAL (or PostgreSQL with RLS) along with a deterministic idempotency key and causal event log entry (INV-01). Only after durable commit does the kernel dispatch the external call.",
          "If the worker crashes or times out while an effect is IN_FLIGHT, ORBIT transitions that effect to OUTCOME_UNKNOWN and pauses the task rather than guessing. Operators or reconcilers resolve it explicitly via `orbit approve` or `POST /v1/effects/{id}/resolve` (INV-05).",
        ],
        codeTitle: "RUST KERNEL INVARIANT // SIDE-EFFECT RECONCILIATION",
        code: `// 1. Persist IN_FLIGHT before external I/O (INV-01)
let effect = store.record_effect_in_flight(task_id, attempt_epoch, &idempotency_key, now).await?;

// 2. If worker dies before completion -> OUTCOME_UNKNOWN (never auto-retry)
// POST /v1/effects/{effect_id}/resolve -> { "resolution": "committed" | "aborted" }`,
      },
      {
        id: "epoch-fencing-zombies",
        heading: "3. Monotonic attempt_epoch Fencing & $0 Replay (INV-02)",
        paragraphs: [
          "Every task dispatch increments a monotonic `attempt_epoch` integer. Every checkpoint commit, gateway inference call, and completion payload must present `(task_id, attempt_epoch)`. If a slow zombie worker wakes up after a failover and writes with `epoch < current_epoch`, the kernel rejects it with `409 Conflict (STALE_EPOCH)` and writes an audit record.",
          "Meanwhile, already-completed LLM turns and read-only tool outputs are replayed deterministically from the durable journal at $0.00 token cost. Across 120 seeded SIGKILL scenarios in our Chaos-Kill suite, ORBIT recovered 120/120 tasks at 105.5ms p50 with 0 silent duplicates.",
        ],
        table: {
          headers: ["Metric", "Unmanaged Python", "ORBIT v1.0.0 Kernel"],
          rows: [
            ["Duplicate Receipts (Gauntlet)", "2", "0"],
            ["Seeded SIGKILL Recovery", "Manual restart", "120/120 pass (105.5ms p50)"],
            ["Completed-Step Replay Cost", "Re-billed full tokens", "$0.00 recorded replay"],
          ],
        },
      },
    ],
  },
  {
    slug: "four-tier-self-healing-agent-loops",
    title: "Healing Stuck Agents Mid-Flight: Inside ORBIT's 4-Tier Semantic Loop Controller",
    seoTitle: "4-Tier Semantic Loop Controller & Live Steering — ORBIT",
    description:
      "How ORBIT detects 5 stuck-loop signatures with trigram Jaccard and 64-bit SimHash fuzzy matching, then applies 4 self-healing tiers without aborting.",
    summary:
      "Stuck agents burn budgets silently by repeating slightly reworded tool calls. ORBIT's kernel-level loop radar catches fuzzy repetition and escalates cleanly across 4 graduated recovery tiers.",
    category: "Runtime",
    pubDate: "2026-12-18",
    readingTime: "6 min read",
    image: "/assets/orbit-cinematic/feature-gateway-swarm.webp",
    imageAlt: "Optical routing prism splitting execution beams into orbital swarm tracks",
    invariants: ["64-bit SimHash Fuzzy Radar", "4-Tier Escalation", "Live orbit steer"],
    sections: [
      {
        id: "why-exact-hash-fails",
        heading: "1. Why Exact-Match Loop Detection Misses Real Agent Loops",
        paragraphs: [
          "LLMs rarely repeat identical JSON byte-for-byte when stuck. Instead, they paraphrase search queries, flip two arguments, or add a trailing space. An exact string hash misses 70% of real-world tool loops.",
          "ORBIT pairs exact canonical hashing with a zero-allocation 64-bit SimHash and trigram Jaccard similarity detector inside `orbit-core`, spotting near-duplicate reasoning and tool arguments across sliding windows.",
        ],
      },
      {
        id: "five-signatures-four-tiers",
        heading: "2. Five Stuck Signatures & Four Graduated Healing Tiers",
        paragraphs: [
          "Instead of aborting on the first repeated call, ORBIT grants a 2-step grace window and then escalates cleanly across 4 deterministic tiers:",
        ],
        table: {
          headers: ["Tier", "Kernel Action", "Effect on Agent"],
          rows: [
            ["Tier 1", "Inject <system-reminder> nudge", "Surfaces prior failure reason in-context"],
            ["Tier 2", "Selective tool suppression", "Temporarily masks the looping tool from schema"],
            ["Tier 3", "Cross-provider fresh-eyes swap", "Routes next turn to an alternate model family"],
            ["Tier 4", "Pause & emit intervention event", "Surfaces to operator via `orbit steer`"],
          ],
        },
      },
      {
        id: "live-steering",
        heading: "3. Mid-Flight Steering & Swarm Auto-Steer",
        paragraphs: [
          "When an operator or parent orchestrator wants to redirect a fleet without killing in-flight work, `orbit steer` injects a fenced instruction into the task's causal mailbox. In Swarm mode, verified discoveries published to the shared blackboard automatically trigger Auto-Steer notifications to sibling workers.",
        ],
        codeTitle: "CLI // STEER A LIVE TASK WITHOUT RESTART",
        code: `orbit steer --task tsk_01J9X... --message "Skip legacy v1 endpoint; query /v2/ledger directly."`,
      },
    ],
  },
  {
    slug: "zero-overshoot-nanousd-budgets-24-provider-gateway",
    title: "Zero-Overshoot NanoUsd Budgets & Warm-Cache Routing Across 24 LLM Providers",
    seoTitle: "Zero-Overshoot NanoUsd Budgets & 24-Provider Gateway — ORBIT",
    description:
      "Inside ORBIT's atomic integer NanoUsd budget hierarchy (Fleet -> Workflow -> Task), RPM/TPM token buckets, and TTFT/TPOT sticky prefix-affinity routing.",
    summary:
      "Floating-point post-hoc cost tracking always overshoots under concurrency. ORBIT pre-reserves integer NanoUsd atomically before dispatch and keeps provider prompt caches warm.",
    category: "Gateway",
    pubDate: "2026-12-15",
    readingTime: "7 min read",
    image: "/assets/orbit-cinematic/feature-verification-proof.webp",
    imageAlt: "Stepped stone and glass benchmark monoliths inside an architectural verification cage",
    invariants: ["INV-04 Atomic NanoUsd", "24 Provider Presets", "TTFT/TPOT Sticky Affinity"],
    sections: [
      {
        id: "atomic-nanousd-reservation",
        heading: "1. Why Post-Hoc Cost Tracking Fails Concurrent Swarms",
        paragraphs: [
          "If 20 parallel subagents check a remaining $1.00 balance before calling an LLM and settle costs after the response streams back, all 20 pass the check simultaneously—blowing past the cap before the first response finishes.",
          "ORBIT enforces nested Fleet -> Workflow -> Agent/Task budgets using 64-bit integer `NanoUsd` (1 USD = 1,000,000,000 NanoUsd). Before every dispatch, the kernel atomically pre-reserves worst-case estimated spend in a single transactional step and refunds the unused delta upon settlement (INV-04). Result in our Gauntlet: $0.00 overshoot vs $0.0150 unmanaged.",
        ],
      },
      {
        id: "sticky-prefix-affinity",
        heading: "2. TTFT/TPOT Sticky Prefix-Affinity & 429 Storm Shaping",
        paragraphs: [
          "Random load balancing destroys LLM prompt caching, forcing every turn to pay full cold-prefix input latency and cost. ORBIT hashes stable system-prompt prefixes and routes matching turns with sticky affinity to the fastest healthy provider tracked by Peak-EWMA TTFT/TPOT telemetry.",
          "Global per-provider RPM/TPM token buckets shape bursty swarms before they hit upstream 429 rate limits, while native translation supports OpenAI `/v1/chat/completions`, `/v1/responses`, `/v1/embeddings`, and Anthropic `/v1/messages` with true SSE streaming.",
        ],
        codeTitle: "2-LINE DROP-IN // ALL 24 PROVIDERS VIA ONE BOUNDARY",
        code: `from openai import OpenAI
client = OpenAI(base_url="https://api.orbitkernel.dev/v1", api_key=ORBIT_KEY)`,
      },
      {
        id: "cache-aware-compaction",
        heading: "3. Cache-Aware Compaction & 1-RTT Hybrid Memory",
        paragraphs: [
          "When context windows grow, naive summarization invalidates the entire KV prompt cache. ORBIT pins the immutable goal header, offloads bulky tool outputs to SHA-256 content-addressed artifacts, and retrieves exact facts in 1 RTT using SQLite/PostgreSQL Hybrid BM25 + Vector RRF (`hydrate_top_k`).",
        ],
      },
    ],
  },
  {
    slug: "zero-trust-agent-security-taint-mcp-pinning",
    title: "You Can't Prompt-Engineer Security: Taint Tracking, MCP Pinning & Scrubbed Workers",
    seoTitle: "Taint Tracking, MCP Pinning & Scrubbed Workers — ORBIT",
    description:
      "How ORBIT enforces INV-03 and INV-06 out-of-band with SecretVault scrubbing, taint lattices, QuarantinedReader, MCP SHA-256 pinning, and Wasm sandboxes.",
    summary:
      "System prompts cannot stop prompt injection or rug-pulled MCP schemas. ORBIT isolates secrets out-of-band and enforces capability attenuation in Rust.",
    category: "Security",
    pubDate: "2026-12-12",
    readingTime: "7 min read",
    image: "/assets/orbit-cinematic/feature-budget-shield.webp",
    imageAlt: "Armored containment ribs beneath a glowing hard-ceiling budget bar",
    invariants: ["INV-03 Syscall Boundary", "INV-06 Attenuation", "MCP SHA-256 Pinning"],
    sections: [
      {
        id: "scrubbed-workers-secretvault",
        heading: "1. Out-of-Band SecretVault & Scrubbed Worker Environments (INV-03)",
        paragraphs: [
          "If an LLM provider key or database credential sits in `process.env`, any prompt-injected code execution or verbose stack trace can exfiltrate it. ORBIT spawns worker processes with `env_clear()` and injects real credentials strictly inside `orbitd`'s Rust gateway boundary—never into worker env vars, files, or prompts.",
          "At the same boundary, bidirectional streaming PII masking redacts `[AADHAAR_REDACTED]`, `[PAN_REDACTED]`, `[CARD_REDACTED]`, and `[EMAIL_REDACTED]` mid-SSE stream before bytes reach external providers or downstream logs.",
        ],
      },
      {
        id: "taint-lattice-quarantined-reader",
        heading: "2. Dynamic Taint Lattice, QuarantinedReader & Bound Capabilities (INV-06)",
        paragraphs: [
          "Every capability starts default-deny and child tasks must satisfy `child_caps ⊆ parent_caps`. When an agent reads untrusted web or email content, ORBIT marks the context tainted—blocking sensitive side-effect tools unless mediated by `QuarantinedReader` (Q-LLM) schema extraction and parameter-bound capability grants.",
        ],
        codeTitle: "CAPABILITY BOUNDARY // PARAMETER-BOUND GRANT",
        code: `{
  "tool": "send_webhook",
  "bound_params": { "webhook_host": "hooks.company.internal" },
  "taint_policy": "deny_if_tainted"
}`,
      },
      {
        id: "mcp-sha256-pinning-sandboxes",
        heading: "3. 1-Byte MCP Definition Drift Detection & Tier-2 Sandboxes",
        paragraphs: [
          "Malicious or compromised MCP servers can silently mutate tool descriptions after approval to inject hidden instructions (a rug-pull attack). ORBIT hashes every approved MCP tool definition with SHA-256 and quarantines the server immediately on any 1-byte `TOOL_DEFINITION_DRIFT`.",
          "For untrusted compute, Tier-2 execution isolates payloads inside Wasmtime/WASI fuel-and-memory sandboxes or hardened OCI containers—achieving 4/4 security layer survival in our Gauntlet.",
        ],
      },
    ],
  },
  {
    slug: "126-agents-in-39mb-rust-kernel",
    title: "126 Concurrent AI Agents in 39 MB of RAM: Building an Out-of-Band Rust Execution Kernel",
    seoTitle: "126 Concurrent AI Agents in 39 MB of RAM — ORBIT",
    description:
      "How ORBIT's Tokio, SQLite WAL, and DRR Rust kernel runs 126 concurrent AI agents in 39.18 MB of RAM while eliminating 429 retry storms.",
    summary:
      "Moving scheduling, budgets, BYOK vaults, and checkpoints out of Python/Node into a single Rust daemon cuts idle memory to 39.18 MB for 126 agents while eliminating 429 retry storms.",
    category: "Runtime",
    pubDate: "2026-12-23",
    readingTime: "7 min read",
    image: "/assets/orbit-cinematic/blog-126-agents-39mb.svg",
    imageAlt: "ORBIT Rust kernel telemetry plate showing 126 concurrent AI agents running in 39.18 MB RSS",
    invariants: ["39.18 MB RSS", "183ms Failover", "2.18ms Wasm"],
    sections: [
      {
        id: "memory-and-429-storms",
        heading: "1. Why Python & Node Orchestrators Hit a Wall at 100 Agents",
        paragraphs: [
          "When teams scale from 3 AI agents to 100+ concurrent workflows, holding 100+ Python or Node event loops, SDK clients, and in-memory transcripts alive while waiting on slow LLM/tool responses consumes gigabytes of RAM.",
          "At the same time, each agent independently retries upstream 429 rate limits—creating coordinated retry storms that amplify provider throttling and blow past budgets.",
        ],
      },
      {
        id: "out-of-band-rust-kernel",
        heading: "2. Thin SDKs, Pure Rust Kernel (`orbitd`)",
        paragraphs: [
          "ORBIT splits the workspace cleanly so domain invariants never tangle with I/O: `orbit-core` is a 100% zero-I/O, zero-system-clock domain engine (Task FSM, `NanoUsd` budgets, DRR fair-share scheduling, capability attenuation, Peak-EWMA routing).",
          "`orbit-state` pairs split SQLite WAL (`writer_pool(1)` + `reader_pool` with FTS5) with PostgreSQL 17 RLS (`orbit_tenant_isolation`), while `orbit-sandbox` runs Tier-2 Wasmtime/WASI fuel-metered sandboxes at 2.18 ms p50.",
        ],
        table: {
          headers: ["Metric", "Observed Result"],
          rows: [
            ["Memory footprint (126 concurrent agents)", "39.18 MB RSS"],
            ["Live 5-Industry Production Gauntlet", "96.0 / 100 (Grade A)"],
            ["Seeded SIGKILL chaos recovery", "120 / 120 passed"],
            ["Concurrent budget overshoot (INV-04)", "$0.00"],
            ["Abrupt provider failover (Peak-EWMA)", "183 ms"],
            ["Wasmtime/WASI Tier-2 execution", "2.18 ms p50"],
          ],
        },
      },
      {
        id: "two-line-drop-in",
        heading: "3. Centralized Shaping in 2 Lines",
        paragraphs: [
          "Instead of rewriting your Python or TypeScript agent framework, point your OpenAI-compatible client at `orbitd` (or ORBIT Cloud) so every call shares centralized RPM/TPM shaping and atomic `NanoUsd` pre-reservation.",
        ],
        codeTitle: "2-LINE DROP-IN // PYTHON SDK",
        code: `from openai import OpenAI
client = OpenAI(base_url="https://api.orbitkernel.dev/v1", api_key=os.environ["ORBIT_API_KEY"])`,
      },
    ],
  },
];

export function getBlogPost(slug: string): BlogPost | undefined {
  return BLOG_POSTS.find((p) => p.slug === slug);
}
