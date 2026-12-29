import { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  Copy,
  Cpu,
  CreditCard,
  KeyRound,
  Lock,
  Search,
  Server,
  ShieldAlert,
  ShieldCheck,
  Terminal,
} from "lucide-react";
import {
  COMPLIANCE_EXPLAINERS,
  COMPLIANCE_PRESETS,
} from "../lib/complianceCatalog";
import { CloudTopHeader } from "./CloudTopHeader";
import { OrbitB2BFooter } from "./OrbitB2BFooter";
import { TechIcon } from "./TechIcons";
import "./OrbitCloudDocs.css";

interface OrbitCloudDocsProps {
  siteBaseUrl: string;
  isAuthenticated?: boolean;
  needsOnboarding?: boolean;
  onBackHome: () => void;
  onOpenAuth: (mode?: "signin" | "signup") => void;
}

type SdkLang = "python" | "typescript" | "curl";
type ErrorCategory = "all" | "auth" | "billing" | "recovery";

const QUICKSTART_SNIPPETS: Record<SdkLang, string> = {
  python: `import os, requests

resp = requests.post(
    "https://api.orbitkernel.dev/v1/chat/completions",
    headers={
        "Authorization": f"Bearer {os.environ['ORBIT_API_KEY']}",
        "Content-Type": "application/json",
    },
    json={
        "model": "gpt-4o-mini",
        "messages": [{"role": "user", "content": "Summarize kernel invariants."}],
        "max_budget_nano_usd": 50_000_000,  # $0.05 hard cap
    },
    timeout=30,
)
print(resp.json())`,
  typescript: `const resp = await fetch("https://api.orbitkernel.dev/v1/chat/completions", {
  method: "POST",
  headers: {
    Authorization: \`Bearer \${process.env.ORBIT_API_KEY}\`,
    "Content-Type": "application/json",
  },
  body: JSON.stringify({
    model: "gpt-4o-mini",
    messages: [{ role: "user", content: "Summarize kernel invariants." }],
    max_budget_nano_usd: 50_000_000, // $0.05 hard cap
  }),
});
const data = await resp.json();
console.log(data);`,
  curl: `curl -sS https://api.orbitkernel.dev/v1/chat/completions \\
  -H "Authorization: Bearer $ORBIT_API_KEY" \\
  -H "Content-Type: application/json" \\
  -d '{
    "model": "gpt-4o-mini",
    "messages": [{"role": "user", "content": "Summarize kernel invariants."}],
    "max_budget_nano_usd": 50000000
  }'`,
};

const MCP_CONFIG_SNIPPET = `{
  "mcpServers": {
    "orbit": {
      "url": "https://app.orbitkernel.dev/api/mcp",
      "headers": {
        "Authorization": "Bearer $ORBIT_API_KEY"
      }
    }
  }
}`;

const BYOK_PROVIDERS = [
  "openai",
  "anthropic",
  "gemini",
  "xai",
  "deepseek",
  "mistral",
  "cohere",
  "openrouter",
  "nvidia",
  "groq",
  "cerebras",
  "sambanova",
  "fireworks",
  "together",
  "deepinfra",
  "perplexity",
  "huggingface",
  "moonshot",
  "cloudflare",
  "azure_openai",
  "bedrock",
  "vertex",
  "ollama",
  "lmstudio",
  "vllm",
];

const MCP_TOOLS = [
  { name: "orbit_health", desc: "Verify gateway readiness, auth mode, and worker pool status." },
  { name: "orbit_list_tasks", desc: "List tenant-scoped tasks filtered by lifecycle state." },
  { name: "orbit_submit_task", desc: "Dispatch a durable governed task with explicit budget ceiling." },
  { name: "orbit_get_task", desc: "Inspect task FSM state, attempt_epoch, and checkpoints." },
  { name: "orbit_approve_effect", desc: "Resolve an OUTCOME_UNKNOWN paused side effect safely." },
  { name: "orbit_diagnose_error", desc: "Look up root cause and remediation for any ORBIT error code." },
];

interface ErrorCodeEntry {
  status: string;
  code: string;
  category: Exclude<ErrorCategory, "all">;
  tone: "danger" | "warn";
  cause: string;
  fix: string;
}

const ERROR_CODES: ErrorCodeEntry[] = [
  {
    status: "401",
    code: "AUTH_DENIED",
    category: "auth",
    tone: "danger",
    cause: "Missing or invalid Neon Auth JWT or orb_... API key.",
    fix: "Sign in again or mint a fresh scoped orb_... key in the API Keys tab.",
  },
  {
    status: "402",
    code: "TENANT_CREDITS_EXHAUSTED",
    category: "billing",
    tone: "danger",
    cause: "Prepaid NanoUsd balance reached $0.00 hard stop.",
    fix: "Top up a prepaid pack (INR via Razorpay/UPI or USD via Dodo) in Wallet.",
  },
  {
    status: "403",
    code: "ONBOARDING_REQUIRED",
    category: "auth",
    tone: "danger",
    cause: "Account has not completed Stage 2 workspace onboarding & DPDP consent.",
    fix: "Complete Workspace Onboarding in the Cloud portal before minting API keys.",
  },
  {
    status: "403",
    code: "CAPABILITY_DENIED",
    category: "auth",
    tone: "danger",
    cause: "Task requested a tool or network capability outside its blueprint ceiling.",
    fix: "Grant the required capability explicitly on the agent blueprint (INV-06).",
  },
  {
    status: "409",
    code: "STALE_EPOCH",
    category: "recovery",
    tone: "warn",
    cause: "Worker reported state with an outdated attempt_epoch after preemption.",
    fix: "Discard stale worker state; the kernel already fenced the old attempt (INV-02).",
  },
  {
    status: "409",
    code: "OUTCOME_UNKNOWN_PAUSED",
    category: "recovery",
    tone: "warn",
    cause: "Worker crashed while an external side effect was IN_FLIGHT.",
    fix: "Reconcile via POST /v1/effects/{id}/resolve or orbit_approve_effect (INV-05).",
  },
  {
    status: "422",
    code: "BYOK_KEY_REQUIRED",
    category: "auth",
    tone: "warn",
    cause: "No encrypted provider key stored for the requested upstream model.",
    fix: "Save your provider API key in the BYOK Vault tab (AES-256-GCM encrypted).",
  },
];

const ERROR_FILTERS: Array<{ id: ErrorCategory; label: string }> = [
  { id: "all", label: "All" },
  { id: "auth", label: "Auth & Keys" },
  { id: "billing", label: "Billing" },
  { id: "recovery", label: "Recovery" },
];

const NAV_GROUPS = [
  {
    label: "Get Started",
    items: [{ id: "quickstart", label: "Quickstart (5 min)", icon: Terminal }],
  },
  {
    label: "Architecture & Keys",
    items: [
      { id: "byok", label: "BYOK Vault & Providers", icon: Lock },
      { id: "auth", label: "API Keys & Auth", icon: KeyRound },
    ],
  },
  {
    label: "Integrations & MCP",
    items: [{ id: "mcp", label: "MCP Server", icon: Cpu }],
  },
  {
    label: "API & Metering",
    items: [
      { id: "gateway", label: "HTTP Gateway", icon: Server },
      { id: "budgets", label: "Budgets & NanoUsd", icon: CreditCard },
      { id: "compliance", label: "Compliance & PII Shield", icon: ShieldCheck },
    ],
  },
  {
    label: "Troubleshooting",
    items: [
      { id: "errors", label: "Error Codes", icon: ShieldAlert, count: ERROR_CODES.length },
    ],
  },
] as const;

const SDK_CHIPS: ReadonlyArray<{
  name: "python" | "typescript" | "rust" | "mcp" | "openai" | "anthropic" | "langgraph" | "terminal";
  label: string;
  target: string;
  lang?: SdkLang;
}> = [
  { name: "python", label: "Python", target: "quickstart", lang: "python" },
  { name: "typescript", label: "TypeScript", target: "quickstart", lang: "typescript" },
  { name: "rust", label: "Rust", target: "gateway" },
  { name: "mcp", label: "MCP", target: "mcp" },
  { name: "openai", label: "OpenAI", target: "byok" },
  { name: "anthropic", label: "Anthropic", target: "byok" },
  { name: "langgraph", label: "LangGraph", target: "gateway" },
  { name: "terminal", label: "cURL", target: "quickstart", lang: "curl" },
];

const HASH_SECTION_MAP: Record<string, string> = {
  quickstart: "quickstart",
  byok: "byok",
  auth: "auth",
  mcp: "mcp",
  gateway: "gateway",
  capabilities: "gateway",
  budgets: "budgets",
  compliance: "compliance",
  dpdp: "compliance",
  gdpr: "compliance",
  hipaa: "compliance",
  pii: "compliance",
  errors: "errors",
};

export function OrbitCloudDocs({
  siteBaseUrl,
  isAuthenticated = false,
  needsOnboarding = false,
  onBackHome,
  onOpenAuth,
}: OrbitCloudDocsProps) {
  const [query, setQuery] = useState("");
  const [errorCategory, setErrorCategory] = useState<ErrorCategory>("all");
  const [sdkLang, setSdkLang] = useState<SdkLang>("python");
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [activeSection, setActiveSection] = useState("quickstart");
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    const syncHash = () => {
      const raw = window.location.hash.replace(/^#/, "").trim().toLowerCase();
      const target = HASH_SECTION_MAP[raw];
      if (!target) return;
      setActiveSection(target);
      window.requestAnimationFrame(() => {
        document.getElementById(`doc-${target}`)?.scrollIntoView({ behavior: "auto", block: "start" });
      });
    };
    syncHash();
    window.addEventListener("hashchange", syncHash);
    return () => window.removeEventListener("hashchange", syncHash);
  }, []);

  useEffect(() => {
    const handleKey = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      const isTyping = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        searchInputRef.current?.focus();
      } else if (!isTyping && e.key === "/") {
        e.preventDefault();
        searchInputRef.current?.focus();
      }
    };
    window.addEventListener("keydown", handleKey);
    return () => window.removeEventListener("keydown", handleKey);
  }, []);

  const copyText = (id: string, text: string) => {
    if (!navigator.clipboard?.writeText) return;
    navigator.clipboard
      .writeText(text)
      .then(() => {
        setCopiedId(id);
        window.setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1800);
      })
      .catch(() => undefined);
  };

  const filteredErrors = useMemo(() => {
    const q = query.trim().toLowerCase();
    return ERROR_CODES.filter((e) => {
      const catOk = errorCategory === "all" || e.category === errorCategory;
      if (!catOk) return false;
      if (!q) return true;
      return (
        e.code.toLowerCase().includes(q) ||
        e.status.includes(q) ||
        e.cause.toLowerCase().includes(q) ||
        e.fix.toLowerCase().includes(q)
      );
    });
  }, [query, errorCategory]);

  const jumpTo = (id: string) => {
    setActiveSection(id);
    const el = document.getElementById(`doc-${id}`);
    el?.scrollIntoView({ behavior: "smooth", block: "start" });
  };

  const focusSearch = () => {
    searchInputRef.current?.focus();
    searchInputRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
  };

  const handleChipClick = (chip: (typeof SDK_CHIPS)[number]) => {
    if (chip.lang) {
      setSdkLang(chip.lang);
    }
    jumpTo(chip.target);
  };

  const ctaLabel = needsOnboarding
    ? "Complete Profile"
    : isAuthenticated
      ? "Open Console"
      : "Get Started";

  return (
    <div className="ocd-page">
      <CloudTopHeader
        siteBaseUrl={siteBaseUrl}
        active="docs"
        onGoHome={onBackHome}
        onOpenDocs={() => jumpTo("quickstart")}
        onSearchClick={focusSearch}
        ctaLabel={ctaLabel}
        onCtaClick={() => onOpenAuth("signup")}
      />
      <div className="cloud-top-header-spacer" aria-hidden="true" />

      <div className="ocd-shell">
        <aside className="ocd-sidebar" aria-label="Documentation navigation">
          <div className="ocd-search-field">
            <Search size={14} className="ocd-search-glyph" aria-hidden="true" />
            <input
              ref={searchInputRef}
              type="search"
              className="ocd-search-input"
              value={query}
              onChange={(e) => {
                const next = e.target.value;
                setQuery(next);
                const q = next.trim().toLowerCase();
                if (!q) return;
                const matchesCompliance = COMPLIANCE_PRESETS.some(
                  (p) =>
                    p.title.toLowerCase().includes(q) ||
                    p.keywords.some((kw) => kw.includes(q) || q.includes(kw)),
                );
                if (matchesCompliance) {
                  setActiveSection("compliance");
                  document.getElementById("doc-compliance")?.scrollIntoView({ behavior: "smooth", block: "start" });
                } else {
                  setActiveSection("errors");
                }
              }}
              placeholder="Search errors, status…"
              aria-label="Search documentation error codes"
            />
            <kbd className="ocd-search-kbd" aria-hidden="true">/</kbd>
          </div>

          <nav className="ocd-toc" aria-label="Documentation sections">
            {NAV_GROUPS.map((group) => (
              <div key={group.label} className="ocd-toc-group">
                <span className="ocd-toc-label">{group.label}</span>
                {group.items.map((sec) => {
                  const Icon = sec.icon;
                  const count = "count" in sec ? sec.count : undefined;
                  return (
                    <button
                      key={sec.id}
                      type="button"
                      className={`ocd-toc-link${activeSection === sec.id ? " is-active" : ""}`}
                      aria-current={activeSection === sec.id ? "true" : undefined}
                      onClick={() => jumpTo(sec.id)}
                    >
                      <Icon size={14} strokeWidth={1.75} aria-hidden="true" />
                      <span className="ocd-toc-link-text">{sec.label}</span>
                      {count !== undefined && (
                        <span className="ocd-toc-badge">{count}</span>
                      )}
                    </button>
                  );
                })}
              </div>
            ))}
          </nav>

          <div className="ocd-side-cta">
            <h3>Ready to run agents?</h3>
            <p>
              Encrypt your first provider key and mint a scoped orb_... key in under 2 minutes.
            </p>
            <button type="button" className="ocd-side-btn" onClick={() => onOpenAuth("signup")}>
              <span>Launch Workspace</span>
            </button>
          </div>
        </aside>

        <main className="ocd-main">
          <header className="ocd-hero">
            <span className="ocd-eyebrow">
              ORBIT Cloud Documentation · {ERROR_CODES.length} error references
            </span>
            <h1 className="ocd-h1">Developer &amp; Operator Guide</h1>
            <p className="ocd-sub">
              Configure per-tenant AES-256-GCM BYOK keys, mint scoped orb_... tokens, connect AI IDEs via Streamable HTTP MCP, and enforce zero-overshoot NanoUsd budgets.
            </p>

            <div className="ocd-sdk-bar" role="group" aria-label="SDK and integration shortcuts">
              {SDK_CHIPS.map((chip) => {
                const isLangActive = chip.lang !== undefined && sdkLang === chip.lang;
                return (
                  <button
                    key={chip.name}
                    type="button"
                    className={`ocd-sdk-chip${isLangActive ? " is-active" : ""}`}
                    onClick={() => handleChipClick(chip)}
                  >
                    <TechIcon name={chip.name} size={15} />
                    <span>{chip.label}</span>
                  </button>
                );
              })}
            </div>
          </header>

          {/* 01. Quickstart */}
          <section id="doc-quickstart" className="ocd-section">
            <span className="ocd-section-eyebrow">01 · Quickstart</span>
            <h2>First Governed Call in 5 Minutes</h2>
            <p>
              Every request to ORBIT Cloud passes through the Rust kernel&apos;s syscall boundary (INV-03), enforcing capability attenuation and atomic budget pre-reservation before touching an upstream LLM.
            </p>

            <div className="ocd-steps">
              <div className="ocd-step">
                <span className="ocd-step-num">1</span>
                <h3>Complete Workspace Onboarding</h3>
                <p>Sign in and choose Individual or Organization workspace with DPDP consent.</p>
              </div>
              <div className="ocd-step">
                <span className="ocd-step-num">2</span>
                <h3>Store a BYOK Provider Key</h3>
                <p>Encrypt your OpenAI, Anthropic, Gemini, or NIM key with AES-256-GCM.</p>
              </div>
              <div className="ocd-step">
                <span className="ocd-step-num">3</span>
                <h3>Mint a Scoped API Key</h3>
                <p>Generate a one-time orb_... key bound strictly to your isolated tenant_id.</p>
              </div>
              <div className="ocd-step">
                <span className="ocd-step-num">4</span>
                <h3>Dispatch with Hard Cap</h3>
                <p>Pass max_budget_nano_usd so runaway loops stop at $0.00 overshoot.</p>
              </div>
            </div>

            <div className="ocd-code-box">
              <div className="ocd-code-head">
                <div className="ocd-tabs" role="tablist" aria-label="Quickstart language">
                  {(["python", "typescript", "curl"] as SdkLang[]).map((lang) => (
                    <button
                      key={lang}
                      type="button"
                      role="tab"
                      aria-selected={sdkLang === lang}
                      className={`ocd-tab${sdkLang === lang ? " is-active" : ""}`}
                      onClick={() => setSdkLang(lang)}
                    >
                      {lang === "typescript" ? "TypeScript" : lang === "python" ? "Python" : "cURL"}
                    </button>
                  ))}
                </div>
                <button
                  type="button"
                  className="ocd-copy-btn"
                  onClick={() => copyText("quickstart", QUICKSTART_SNIPPETS[sdkLang])}
                >
                  {copiedId === "quickstart" ? <Check size={13} /> : <Copy size={13} />}
                  <span>{copiedId === "quickstart" ? "Copied" : "Copy"}</span>
                </button>
              </div>
              <pre className="ocd-pre">
                <code>{QUICKSTART_SNIPPETS[sdkLang]}</code>
              </pre>
            </div>
          </section>

          {/* 02. BYOK Vault */}
          <section id="doc-byok" className="ocd-section">
            <span className="ocd-section-eyebrow">02 · Zero-Knowledge Vault</span>
            <h2>BYOK Encryption &amp; 24 Provider Presets</h2>
            <p>
              ORBIT Cloud operates with <code>ORBIT_REQUIRE_TENANT_BYOK=1</code>. Upstream provider keys are encrypted at rest with per-tenant AES-256-GCM keys inside <code>orbitd</code>&apos;s SecretVault. Raw keys never appear in worker environment variables, prompts, logs, or admin responses.
            </p>
            <div className="ocd-pill-grid" aria-label="Supported BYOK providers">
              {BYOK_PROVIDERS.map((p) => (
                <span key={p} className="ocd-pill">
                  {p}
                </span>
              ))}
            </div>
          </section>

          {/* 03. API Keys & Auth */}
          <section id="doc-auth" className="ocd-section">
            <span className="ocd-section-eyebrow">03 · Identity &amp; Isolation</span>
            <h2>API Keys &amp; Onboarding Gate</h2>
            <p>
              User sessions authenticate via Neon Managed Better Auth JWTs. Programmatic clients authenticate with tenant-scoped <code>orb_...</code> API keys passed via <code>Authorization: Bearer orb_...</code> or <code>X-Orbit-Api-Key</code>.
            </p>
            <div className="ocd-callout">
              <ShieldAlert size={16} className="ocd-callout-icon" aria-hidden="true" />
              <div>
                <strong>One-Time Reveal:</strong> Plaintext <code>orb_...</code> tokens are shown only once at creation time. Store them in <code>$ORBIT_API_KEY</code> and never commit raw keys to Git.
              </div>
            </div>
          </section>

          {/* 04. MCP Server */}
          <section id="doc-mcp" className="ocd-section">
            <span className="ocd-section-eyebrow">04 · Streamable HTTP MCP</span>
            <h2>Connect Claude, Cursor, or Windsurf</h2>
            <p>
              ORBIT exposes a spec-compliant JSON-RPC 2.0 Streamable HTTP MCP server at <code>POST /api/mcp</code> (proxied to <code>POST /v1/mcp</code>). Connect any MCP-compatible IDE or agent client using your <code>orb_...</code> token.
            </p>
            <div className="ocd-code-box" style={{ marginBottom: 18 }}>
              <div className="ocd-code-head">
                <span className="ocd-tab is-active">mcp.json</span>
                <button
                  type="button"
                  className="ocd-copy-btn"
                  onClick={() => copyText("mcp", MCP_CONFIG_SNIPPET)}
                >
                  {copiedId === "mcp" ? <Check size={13} /> : <Copy size={13} />}
                  <span>{copiedId === "mcp" ? "Copied" : "Copy"}</span>
                </button>
              </div>
              <pre className="ocd-pre">
                <code>{MCP_CONFIG_SNIPPET}</code>
              </pre>
            </div>

            <div className="ocd-table-wrap">
              <table className="ocd-table">
                <thead>
                  <tr>
                    <th>MCP Tool</th>
                    <th>Purpose</th>
                  </tr>
                </thead>
                <tbody>
                  {MCP_TOOLS.map((t) => (
                    <tr key={t.name}>
                      <td>
                        <code>{t.name}</code>
                      </td>
                      <td>{t.desc}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </section>

          {/* 05. HTTP Gateway */}
          <section id="doc-gateway" className="ocd-section">
            <span className="ocd-section-eyebrow">05 · Control Plane API</span>
            <h2>Core HTTP v1 Endpoints</h2>
            <div className="ocd-table-wrap">
              <table className="ocd-table">
                <thead>
                  <tr>
                    <th>Method &amp; Path</th>
                    <th>Description</th>
                  </tr>
                </thead>
                <tbody>
                  <tr>
                    <td>
                      <code>POST /v1/chat/completions</code>
                    </td>
                    <td>Governed OpenAI-compatible inference through BYOK SecretVault + budget shield.</td>
                  </tr>
                  <tr>
                    <td>
                      <code>POST /v1/tasks</code>
                    </td>
                    <td>Submit a durable stateful task with monotonic attempt_epoch fencing.</td>
                  </tr>
                  <tr>
                    <td>
                      <code>POST /v1/effects/{"{id}"}/resolve</code>
                    </td>
                    <td>Human/operator resolution for OUTCOME_UNKNOWN paused side effects.</td>
                  </tr>
                  <tr>
                    <td>
                      <code>POST /api/mcp</code>
                    </td>
                    <td>Streamable HTTP MCP JSON-RPC 2.0 endpoint for IDE and agent tools.</td>
                  </tr>
                </tbody>
              </table>
            </div>
          </section>

          {/* 06. Budgets & NanoUsd */}
          <section id="doc-budgets" className="ocd-section">
            <span className="ocd-section-eyebrow">06 · Metering &amp; Billing</span>
            <h2>Atomic NanoUsd Budgets &amp; Rates</h2>
            <p>
              All metering uses exact 64-bit integer <code>NanoUsd</code> (<code>1 USD = 1,000,000,000 NanoUsd</code>) with zero floating-point drift. Credits are pre-reserved before dispatch and settled upon completion.
            </p>
            <div className="ocd-table-wrap">
              <table className="ocd-table">
                <thead>
                  <tr>
                    <th>Metered Operation</th>
                    <th>Rate</th>
                    <th>Exact NanoUsd</th>
                  </tr>
                </thead>
                <tbody>
                  <tr>
                    <td>LLM Gateway Call (BYOK)</td>
                    <td>$0.50 / 1,000 calls</td>
                    <td>
                      <code>500,000</code> / call
                    </td>
                  </tr>
                  <tr>
                    <td>Durable Task / Step</td>
                    <td>$1.50 / 1,000 steps</td>
                    <td>
                      <code>1,500,000</code> / step
                    </td>
                  </tr>
                  <tr>
                    <td>PII / Security Check</td>
                    <td>$2.50 / 1,000 checks</td>
                    <td>
                      <code>2,500,000</code> / check
                    </td>
                  </tr>
                  <tr>
                    <td>Artifact &amp; DB Storage</td>
                    <td>$0.15 / GB-month</td>
                    <td>
                      <code>150,000,000</code> / GB-mo
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
          </section>

          {/* 06. Compliance & PII Shield */}
          <section id="doc-compliance" className="ocd-section">
            <span className="ocd-section-eyebrow">06 · Compliance &amp; PII Shield</span>
            <h2>India DPDP, EU GDPR, US HIPAA &amp; Strict All</h2>
            <p>
              Choose a compliance preset per workspace or override per project. ORBIT enforces technical PII detection and masking before prompts leave the kernel and across live streamed responses.
            </p>

            <div className="ocd-table-wrap" style={{ marginBottom: 24 }}>
              <table className="ocd-table">
                <thead>
                  <tr>
                    <th>Preset</th>
                    <th>Jurisdiction / Law</th>
                    <th>Best For</th>
                    <th>Identifiers Protected</th>
                  </tr>
                </thead>
                <tbody>
                  {COMPLIANCE_PRESETS.map((p) => (
                    <tr key={p.id}>
                      <td>
                        <strong>{p.title}</strong>
                      </td>
                      <td>
                        <strong>{p.jurisdiction}</strong>
                        <br />
                        <span style={{ fontSize: 12.5 }}>{p.lawTitle}</span>
                      </td>
                      <td>{p.bestFor}</td>
                      <td>{p.summary}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            <div style={{ display: "grid", gap: 16, marginBottom: 24 }}>
              {COMPLIANCE_PRESETS.map((p) => (
                <div
                  key={`ex-${p.id}`}
                  style={{
                    padding: "16px 18px",
                    borderRadius: 10,
                    background: "var(--glass-bg)",
                    border: "1px solid var(--border-hairline)",
                    display: "grid",
                    gap: 10,
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline", flexWrap: "wrap", gap: 8 }}>
                    <strong style={{ fontSize: 14.5, color: "var(--ink-primary)" }}>{p.title}</strong>
                    <span style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--accent-brand)" }}>
                      {p.jurisdiction}
                    </span>
                  </div>
                  <p style={{ margin: 0, fontSize: 13.5, lineHeight: 1.55, color: "var(--ink-secondary)" }}>
                    {p.whoNeedsIt}
                  </p>
                  <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(240px, 1fr))", gap: 10 }}>
                    <div className="ocd-code-box" style={{ padding: "10px 12px" }}>
                      <div style={{ fontFamily: "var(--font-mono)", fontSize: 10.5, color: "var(--status-danger)", marginBottom: 4 }}>
                        BEFORE (RAW INPUT)
                      </div>
                      <code style={{ background: "transparent", border: 0, padding: 0, fontSize: 12, color: "var(--bg-code-ink)" }}>
                        {p.exampleBefore}
                      </code>
                    </div>
                    <div className="ocd-code-box" style={{ padding: "10px 12px" }}>
                      <div style={{ fontFamily: "var(--font-mono)", fontSize: 10.5, color: "var(--status-ok)", marginBottom: 4 }}>
                        AFTER (ORBIT MASKED)
                      </div>
                      <code style={{ background: "transparent", border: 0, padding: 0, fontSize: 12, color: "var(--bg-code-ink)" }}>
                        {p.exampleAfter}
                      </code>
                    </div>
                  </div>
                </div>
              ))}
            </div>

            <div className="ocd-steps" style={{ marginBottom: 16 }}>
              <div className="ocd-step">
                <h3>Mask (Recommended) vs. Block</h3>
                <p>
                  {COMPLIANCE_EXPLAINERS.maskVsBlock.mask} {COMPLIANCE_EXPLAINERS.maskVsBlock.block}
                </p>
              </div>
              <div className="ocd-step">
                <h3>Bidirectional Streaming SSE Protection</h3>
                <p>{COMPLIANCE_EXPLAINERS.streamingSse}</p>
              </div>
              <div className="ocd-step" style={{ gridColumn: "1 / -1" }}>
                <h3>4-Tier Loop Self-Healing</h3>
                <p>{COMPLIANCE_EXPLAINERS.loopHealing}</p>
              </div>
            </div>

            <div className="ocd-callout">
              <ShieldAlert size={16} className="ocd-callout-icon" aria-hidden="true" />
              <div>
                <strong>Disclaimer:</strong> {COMPLIANCE_EXPLAINERS.disclaimer}
              </div>
            </div>
          </section>

          {/* 07. Error Codes */}
          <section id="doc-errors" className="ocd-section">
            <span className="ocd-section-eyebrow">07 · Troubleshooting</span>
            <h2>Common Error Codes</h2>
            <p>
              Filter by category or press <code>/</code> to search by HTTP status, error code, or keyword.
            </p>

            <div className="ocd-filter-row" role="group" aria-label="Filter error codes by category">
              {ERROR_FILTERS.map((f) => (
                <button
                  key={f.id}
                  type="button"
                  className={`ocd-filter-pill${errorCategory === f.id ? " is-active" : ""}`}
                  aria-pressed={errorCategory === f.id}
                  onClick={() => setErrorCategory(f.id)}
                >
                  {f.label}
                </button>
              ))}
            </div>

            <div className="ocd-table-wrap">
              <table className="ocd-table">
                <thead>
                  <tr>
                    <th>Status</th>
                    <th>Code</th>
                    <th>Cause &amp; Resolution</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredErrors.length === 0 ? (
                    <tr>
                      <td colSpan={3}>No error codes match &ldquo;{query}&rdquo;.</td>
                    </tr>
                  ) : (
                    filteredErrors.map((err) => (
                      <tr key={err.code}>
                        <td>
                          <span className={`ocd-status-tag is-${err.tone}`}>
                            {err.status}
                          </span>
                        </td>
                        <td>
                          <code>{err.code}</code>
                        </td>
                        <td>
                          <strong>{err.cause}</strong>
                          <br />
                          {err.fix}
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </section>
        </main>
      </div>

      <OrbitB2BFooter siteBaseUrl={siteBaseUrl} />
    </div>
  );
}
