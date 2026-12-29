import { useState } from "react";
import { OrbitB2BFooter } from "./OrbitB2BFooter";
import { ThemeToggle } from "./ThemeToggle";

export interface UseCasesViewProps {
  siteBaseUrl: string;
  isAuthenticated?: boolean;
  onGoHome: () => void;
  onOpenDocs: () => void;
  onOpenDashboard: () => void;
}

type UseCaseCategory = "all" | "finance" | "compliance" | "swarms" | "security";

interface UseCaseItem {
  idx: string;
  category: Exclude<UseCaseCategory, "all">;
  tag: string;
  accent: "green" | "red";
  title: string;
  problem: string;
  enforcement: string;
  flow: string[];
  guarantee: string;
}

const USE_CASES: UseCaseItem[] = [
  {
    idx: "01",
    category: "finance",
    tag: "Finance",
    accent: "red",
    title: "Financial, billing & checkout agents",
    problem:
      "When an agent crashes mid-flight after hitting a payment API, blind retries trigger duplicate charges and silent budget overruns.",
    enforcement:
      "ORBIT records every external side effect as IN_FLIGHT before execution, fences writes with monotonic attempt_epoch, transitions ambiguous crashes to OUTCOME_UNKNOWN for human resolution, and enforces atomic NanoUsd $0.00 hard spend caps.",
    flow: ["Reserve NanoUsd", "Mark IN_FLIGHT", "Epoch Fence", "OUTCOME_UNKNOWN Gate"],
    guarantee: "Zero blind duplicate retries · $0.00 overshoot",
  },
  {
    idx: "02",
    category: "compliance",
    tag: "Compliance",
    accent: "green",
    title: "Regulated support & healthcare agents",
    problem:
      "Sending Aadhaar, PAN, SSN, IBAN, or card numbers directly into third-party LLM prompts violates DPDP, GDPR, and HIPAA boundaries.",
    enforcement:
      "Bidirectional PII tokenization masks sensitive entities before leaving the kernel and restores authorized tokens across both standard JSON and live SSE streams without leaking raw secrets into prompts, logs, or provider memory.",
    flow: ["Inbound PII Scan", "Tokenize", "Upstream LLM", "Stream Detokenize"],
    guarantee: "DPDP · GDPR · HIPAA bidirectional masking",
  },
  {
    idx: "03",
    category: "swarms",
    tag: "Swarms",
    accent: "green",
    title: "Multi-agent research & coding swarms",
    problem:
      "Parallel agents starve one another, hit provider 429 outages, lose shared state, or burn credits in runaway rephrased loops.",
    enforcement:
      "DRR fair-share scheduling balances tenant and workflow workers, isolates project memory, fails over cleanly across BYOK keys (Website Vault or RAM-only Local .env Pass-Through), and triggers 4-tier loop self-healing automatically.",
    flow: ["DRR Scheduler", "BYOK Failover", "Isolated Memory", "Loop Watchdog"],
    guarantee: "Fair-share concurrency · 4-tier loop healing",
  },
  {
    idx: "04",
    category: "security",
    tag: "Security",
    accent: "red",
    title: "Enterprise tool & MCP governance",
    problem:
      "Mutated MCP tool descriptions, rug-pull schema drift, and prompt injections can silently exfiltrate workspace data.",
    enforcement:
      "Every MCP tool manifest is pinned by SHA-256 against drift, dynamic taint tracking blocks untrusted context from reaching sensitive sinks, and high-risk actions pause cleanly in Human Approvals.",
    flow: ["SHA-256 Tool Pin", "Taint Tracking", "Capability Ceiling", "Human Approval"],
    guarantee: "Default-deny capabilities · Drift quarantine",
  },
];

const FILTERS: Array<{ id: UseCaseCategory; label: string }> = [
  { id: "all", label: "All" },
  { id: "finance", label: "Finance" },
  { id: "compliance", label: "Compliance" },
  { id: "swarms", label: "Swarms" },
  { id: "security", label: "Security" },
];

export function UseCasesView({
  siteBaseUrl,
  isAuthenticated = false,
  onGoHome,
  onOpenDocs,
  onOpenDashboard,
}: UseCasesViewProps) {
  const [filter, setFilter] = useState<UseCaseCategory>("all");

  const visible =
    filter === "all" ? USE_CASES : USE_CASES.filter((u) => u.category === filter);

  return (
    <div style={{ minHeight: "100vh", display: "flex", flexDirection: "column", background: "var(--bg-paper)", color: "var(--ink-primary)" }}>
      {/* Unified Fixed Main Header */}
      <header className="acct-topbar" style={{ position: "sticky", top: 0, zIndex: 50 }}>
        <div className="acct-topbar-left">
          <button type="button" className="acct-brand-btn" onClick={onGoHome} aria-label="ORBIT Cloud Home">
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
              <circle cx="12" cy="12" r="9.5" stroke="currentColor" strokeWidth="1.5" />
              <circle cx="12" cy="12" r="5.2" stroke="var(--emerald, var(--status-ok))" strokeWidth="1.5" />
              <circle cx="12" cy="12" r="1.8" fill="currentColor" />
            </svg>
            <span className="acct-brand-wordmark">ORBIT</span>
          </button>
        </div>

        <nav className="acct-topbar-nav acct-top-links" aria-label="Primary site navigation">
          <a href={`${siteBaseUrl}/`}>Platform</a>
          <button
            type="button"
            onClick={onOpenDocs}
            style={{ background: "transparent", border: 0, color: "inherit", font: "inherit", cursor: "pointer" }}
          >
            Docs
          </button>
          <a href={`${siteBaseUrl}/pricing/`}>Pricing</a>
          <span aria-current="page" style={{ color: "var(--ink-primary)", fontWeight: 600 }}>
            Use Cases
          </span>
          <a href={`${siteBaseUrl}/blogs/`}>Resources</a>
        </nav>

        <div className="acct-topbar-right">
          <ThemeToggle />
          <button type="button" className="btn btn-primary" style={{ minHeight: 32, fontSize: 12.5, padding: "0 12px" }} onClick={onOpenDashboard}>
            {isAuthenticated ? "Dashboard" : "Sign in"}
          </button>
        </div>
      </header>

      <main style={{ flex: "1 0 auto", width: "100%", maxWidth: 1180, margin: "0 auto", padding: "clamp(48px, 6vw, 80px) clamp(20px, 4vw, 48px) 80px" }}>
        <header style={{ maxWidth: "66ch", marginBottom: 40 }}>
          <h1
            style={{
              margin: 0,
              fontSize: "clamp(2rem, 4vw, 3.1rem)",
              fontWeight: 600,
              letterSpacing: "-0.03em",
              lineHeight: 1.08,
              color: "var(--ink-primary)",
            }}
          >
            Production workloads governed{" "}
            <em style={{ fontFamily: "var(--font-serif)", fontStyle: "italic", fontWeight: 400 }}>
              by the kernel.
            </em>
          </h1>
          <p style={{ margin: "16px 0 0", fontSize: "1.03rem", lineHeight: 1.6, color: "var(--ink-secondary)" }}>
            Four operational patterns where deterministic control, fencing epochs, and zero-trust boundaries protect real money, data, and uptime.
          </p>
        </header>

        {/* Interactive Category Filter */}
        <div
          className="dash-seg-group"
          role="tablist"
          aria-label="Filter use cases"
          style={{ marginBottom: 36, width: "fit-content" }}
        >
          {FILTERS.map((f) => (
            <button
              key={f.id}
              type="button"
              role="tab"
              aria-selected={filter === f.id}
              className={`dash-seg-btn ${filter === f.id ? "is-active" : ""}`}
              onClick={() => setFilter(f.id)}
            >
              {f.label}
            </button>
          ))}
        </div>

        {/* Crisp Editorial 01-04 Hairline Rows */}
        <div style={{ display: "grid", gap: 0 }}>
          {visible.map((item) => (
            <article
              key={item.idx}
              style={{
                display: "grid",
                gridTemplateColumns: "minmax(0, 5fr) minmax(0, 7fr)",
                gap: "clamp(20px, 3vw, 48px)",
                paddingBlock: "36px",
                borderTop: "1px solid var(--border-hairline)",
                alignItems: "start",
              }}
              className="uc-editorial-row"
            >
              <div style={{ display: "grid", gap: 10 }}>
                <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                  <span
                    className="mono"
                    style={{
                      fontSize: 12,
                      fontWeight: 600,
                      color: item.accent === "red" ? "var(--danger, var(--status-danger))" : "var(--status-ok, var(--status-ok))",
                      fontVariantNumeric: "tabular-nums",
                    }}
                  >
                    {item.idx}
                  </span>
                  <span
                    style={{
                      fontSize: 12,
                      fontWeight: 500,
                      color: "var(--ink-muted)",
                    }}
                  >
                    {item.tag}
                  </span>
                </div>
                <h2 style={{ margin: 0, fontSize: "1.35rem", fontWeight: 600, letterSpacing: "-0.02em", lineHeight: 1.22, color: "var(--ink-primary)" }}>
                  {item.title}
                </h2>
                <div className="mono" style={{ fontSize: 12, color: item.accent === "red" ? "var(--danger-ink, var(--status-danger))" : "var(--status-ok, var(--status-ok))" }}>
                  {item.guarantee}
                </div>
              </div>

              <div style={{ display: "grid", gap: 14 }}>
                <p style={{ margin: 0, fontSize: "0.95rem", lineHeight: 1.6, color: "var(--ink-secondary)", maxWidth: "64ch" }}>
                  <strong style={{ color: "var(--ink-primary)", fontWeight: 600 }}>Challenge:</strong>{" "}
                  {item.problem}
                </p>
                <p style={{ margin: 0, fontSize: "0.95rem", lineHeight: 1.6, color: "var(--ink-secondary)", maxWidth: "64ch" }}>
                  <strong style={{ color: "var(--ink-primary)", fontWeight: 600 }}>ORBIT enforcement:</strong>{" "}
                  {item.enforcement}
                </p>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 8, paddingTop: 4 }}>
                  {item.flow.map((step, idx) => (
                    <span
                      key={step}
                      className="mono"
                      style={{
                        fontSize: 11.5,
                        padding: "4px 9px",
                        borderRadius: 6,
                        background: "var(--bg-alabaster)",
                        border: "1px solid var(--border-hairline)",
                        color: "var(--ink-primary)",
                      }}
                    >
                      {idx + 1}. {step}
                    </span>
                  ))}
                </div>
              </div>
            </article>
          ))}
        </div>

        {/* Closing Action Strip (zero arrows) */}
        <section
          style={{
            marginTop: 48,
            paddingTop: 32,
            borderTop: "1px solid var(--border-hairline)",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 16,
          }}
        >
          <div>
            <h2 style={{ margin: 0, fontSize: "1.25rem", fontWeight: 600, color: "var(--ink-primary)" }}>
              Run governed agents in your workspace
            </h2>
            <p style={{ margin: "4px 0 0", fontSize: "0.92rem", color: "var(--ink-secondary)" }}>
              Start with your existing BYOK keys or zero-storage Local .env Pass-Through.
            </p>
          </div>
          <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
            <button type="button" className="btn btn-primary" style={{ minHeight: 38, padding: "0 16px" }} onClick={onOpenDashboard}>
              Open Dashboard
            </button>
            <button type="button" className="btn" style={{ minHeight: 38, padding: "0 16px" }} onClick={onOpenDocs}>
              Read Docs
            </button>
          </div>
        </section>
      </main>

      <OrbitB2BFooter siteBaseUrl={siteBaseUrl} />
    </div>
  );
}
