import { useCallback, useEffect, useRef, useState } from "react";
import { ArrowRight, Cpu, Lock, ShieldCheck } from "lucide-react";
import Magnet from "./reactbits/Magnet";
import SpotlightCard from "./reactbits/SpotlightCard";
import "./OrbitCloudLanding.css";

interface OrbitCloudLandingProps {
  siteBaseUrl: string;
  isAuthenticated?: boolean;
  needsOnboarding?: boolean;
  userFullName?: string;
  userEmail?: string;
  userAvatarUrl?: string | null;
  onOpenAuth: (mode?: "signin" | "signup") => void;
  onOpenDashboard?: () => void;
  onOpenProfile?: () => void;
  onOpenOnboarding?: () => void;
  onOpenDocs: () => void;
}

const HERO_BG_SRC = `${import.meta.env.BASE_URL}assets/orbit-cloud-hero-bg.png`;
const SLIDE_BG_SRC = `${import.meta.env.BASE_URL}assets/orbit-cloud-slide-bg.png`;

const SLIDES = [
  { id: "01", label: "Horizon Core" },
  { id: "02", label: "Execution Engine" },
  { id: "03", label: "Safety Shield" },
  { id: "04", label: "Cloud Economics" },
] as const;

type CodeLang = "python" | "typescript" | "curl";

const GATEWAY_SNIPPETS: Record<CodeLang, string> = {
  python: `from openai import OpenAI

client = OpenAI(base_url="https://api.orbitkernel.dev/v1", api_key=ORBIT_KEY)
resp = client.chat.completions.create(
    model="gpt-4o-mini",
    messages=[{"role": "user", "content": "Reconcile ledger."}],
)`,
  typescript: `import OpenAI from "openai";

const client = new OpenAI({ baseURL: "https://api.orbitkernel.dev/v1", apiKey: ORBIT_KEY });
const resp = await client.chat.completions.create({
  model: "gpt-4o-mini",
  messages: [{ role: "user", content: "Reconcile ledger." }],
});`,
  curl: `curl -sS https://api.orbitkernel.dev/v1/chat/completions \\
  -H "Authorization: Bearer $ORBIT_API_KEY" \\
  -H "Content-Type: application/json" \\
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"Reconcile ledger."}]}'`,
};

const MARQUEE_ITEMS = [
  { name: "OpenAI", mono: false },
  { name: "Anthropic", mono: false },
  { name: "Google Gemini", mono: false },
  { name: "NVIDIA NIM", mono: true },
  { name: "OpenRouter", mono: false },
  { name: "Groq", mono: true },
  { name: "xAI Grok", mono: false },
  { name: "DeepSeek", mono: false },
  { name: "Mistral AI", mono: false },
  { name: "AWS Bedrock", mono: true },
  { name: "Azure OpenAI", mono: false },
  { name: "Wasmtime", mono: true },
  { name: "PostgreSQL 17", mono: false },
  { name: "MCP Protocol", mono: true },
] as const;

export function OrbitCloudLanding({
  siteBaseUrl,
  isAuthenticated = false,
  needsOnboarding = false,
  userFullName,
  userEmail,
  userAvatarUrl,
  onOpenAuth,
  onOpenDashboard,
  onOpenProfile,
  onOpenOnboarding,
  onOpenDocs,
}: OrbitCloudLandingProps) {
  const wheelLockUntilRef = useRef(0);
  const [activeIndex, setActiveIndex] = useState(0);
  const [codeLang, setCodeLang] = useState<CodeLang>("python");

  const initials =
    (userFullName || userEmail || "OR")
      .trim()
      .split(/\s+/)
      .slice(0, 2)
      .map((p) => p[0]?.toUpperCase() ?? "")
      .join("") || "OR";

  const profileTitle = [userFullName, userEmail].filter(Boolean).join(" · ") || "Account Profile";

  const handlePrimaryCta = useCallback(() => {
    if (needsOnboarding && onOpenOnboarding) {
      onOpenOnboarding();
      return;
    }
    if (isAuthenticated && onOpenDashboard) {
      onOpenDashboard();
      return;
    }
    onOpenAuth("signup");
  }, [isAuthenticated, needsOnboarding, onOpenAuth, onOpenDashboard, onOpenOnboarding]);

  const [isMobile, setIsMobile] = useState(() =>
    typeof window !== "undefined" ? window.matchMedia("(max-width: 820px)").matches : false,
  );
  const activeIndexRef = useRef(activeIndex);
  activeIndexRef.current = activeIndex;

  const goToSlide = useCallback((idx: number) => {
    const clamped = Math.max(0, Math.min(SLIDES.length - 1, idx));
    activeIndexRef.current = clamped;
    setActiveIndex(clamped);
    if (window.innerWidth > 820) {
      window.scrollTo({
        top: clamped * window.innerHeight,
        behavior: "smooth",
      });
    }
  }, []);

  useEffect(() => {
    const mq = window.matchMedia("(max-width: 820px)");
    const onMqChange = (ev: MediaQueryListEvent) => setIsMobile(ev.matches);
    setIsMobile(mq.matches);
    mq.addEventListener("change", onMqChange);

    const onScroll = () => {
      if (window.innerWidth <= 820) return;
      const vh = window.innerHeight || 1;
      const idx = Math.max(0, Math.min(SLIDES.length - 1, Math.round(window.scrollY / vh)));
      activeIndexRef.current = idx;
      setActiveIndex(idx);
    };

    const onWheel = (e: WheelEvent) => {
      if (window.innerWidth <= 820) return;
      const target = e.target as HTMLElement | null;
      if (target?.closest("pre")) return;

      const vh = window.innerHeight || 1;
      const maxRunwayY = (SLIDES.length - 1) * vh;
      const y = window.scrollY;
      const currentIdx = Math.max(0, Math.min(SLIDES.length - 1, Math.round(y / vh)));

      if (e.deltaY > 14 && y < maxRunwayY - 12) {
        e.preventDefault();
        const now = performance.now();
        if (now < wheelLockUntilRef.current) return;
        wheelLockUntilRef.current = now + 760;
        goToSlide(currentIdx + 1);
      } else if (e.deltaY < -14 && y <= maxRunwayY + 16 && currentIdx > 0) {
        e.preventDefault();
        const now = performance.now();
        if (now < wheelLockUntilRef.current) return;
        wheelLockUntilRef.current = now + 760;
        goToSlide(currentIdx - 1);
      }
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (window.innerWidth <= 820) return;
      const target = e.target as HTMLElement | null;
      if (
        target?.closest('[role="tablist"], input, textarea, select, [contenteditable="true"]')
      ) {
        return;
      }
      if (e.key === "ArrowRight") {
        goToSlide(activeIndexRef.current + 1);
      } else if (e.key === "ArrowLeft") {
        goToSlide(activeIndexRef.current - 1);
      }
    };

    window.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("wheel", onWheel, { passive: false });
    window.addEventListener("keydown", onKeyDown);
    return () => {
      mq.removeEventListener("change", onMqChange);
      window.removeEventListener("scroll", onScroll);
      window.removeEventListener("wheel", onWheel);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [goToSlide]);

  return (
    <div className="ocl-page-wrap">
    <div className="ocl-scroll-runway">
    <div className="ocl-viewport">
      {/* Top Fixed Unboxed Header */}
      <header className="ocl-header">
        <button
          type="button"
          className="ocl-brand"
          onClick={() => goToSlide(0)}
          aria-label="ORBIT Cloud Home"
        >
          <svg width="22" height="22" viewBox="0 0 24 24" fill="none" aria-hidden="true">
            <circle cx="12" cy="12" r="9.5" stroke="rgba(245,246,248,0.8)" strokeWidth="1.4" />
            <circle cx="12" cy="12" r="5" stroke="#E5984B" strokeWidth="1.4" />
          </svg>
          <span className="ocl-brand-text">ORBIT CLOUD</span>
        </button>

        <nav className="ocl-nav" aria-label="ORBIT Cloud navigation">
          <button
            type="button"
            className={`ocl-nav-link${activeIndex === 0 ? " is-active" : ""}`}
            onClick={() => goToSlide(0)}
          >
            Home
          </button>
          <button
            type="button"
            className={`ocl-nav-link${activeIndex === 1 ? " is-active" : ""}`}
            onClick={() => goToSlide(1)}
          >
            Engine
          </button>
          <button
            type="button"
            className={`ocl-nav-link${activeIndex === 2 ? " is-active" : ""}`}
            onClick={() => goToSlide(2)}
          >
            Safety
          </button>
          <button
            type="button"
            className={`ocl-nav-link${activeIndex === 3 ? " is-active" : ""}`}
            onClick={() => goToSlide(3)}
          >
            Pricing
          </button>
          <button type="button" className="ocl-nav-link" onClick={onOpenDocs}>
            Docs
          </button>
        </nav>

        {needsOnboarding ? (
          <div className="ocl-header-auth">
            <button
              type="button"
              className="ocl-nav-signin"
              onClick={() => (onOpenOnboarding ? onOpenOnboarding() : onOpenAuth("signin"))}
            >
              <span>Complete Profile</span>
              <ArrowRight size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="ocl-profile-btn"
              aria-label="Open profile and workspace menu"
              title={profileTitle}
              onClick={() => (onOpenOnboarding ? onOpenOnboarding() : onOpenAuth("signin"))}
            >
              <span className="ocl-profile-ring">
                {userAvatarUrl ? (
                  <img src={userAvatarUrl} alt="" className="ocl-profile-img" />
                ) : (
                  <span>{initials}</span>
                )}
              </span>
            </button>
          </div>
        ) : isAuthenticated ? (
          <div className="ocl-header-auth">
            <button
              type="button"
              className="ocl-nav-signin"
              onClick={() => (onOpenDashboard ? onOpenDashboard() : onOpenAuth("signin"))}
            >
              <span>Dashboard</span>
              <ArrowRight size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="ocl-profile-btn"
              aria-label="Open profile and workspace menu"
              title={profileTitle}
              onClick={() => (onOpenProfile ? onOpenProfile() : onOpenAuth("signin"))}
            >
              <span className="ocl-profile-ring">
                {userAvatarUrl ? (
                  <img src={userAvatarUrl} alt="" className="ocl-profile-img" />
                ) : (
                  <span>{initials}</span>
                )}
              </span>
            </button>
          </div>
        ) : (
          <button
            type="button"
            className="ocl-nav-signin"
            onClick={() => onOpenAuth("signin")}
          >
            <span>Sign In</span>
            <ArrowRight size={14} aria-hidden="true" />
          </button>
        )}
      </header>

      {/* Horizontal Scroll Container */}
      <div
        className="ocl-track"
        style={{ transform: `translate3d(-${activeIndex * 100}vw, 0, 0)` }}
        role="region"
        aria-label="ORBIT Cloud horizontal showcase"
      >
        {/* Slide 01 — Horizon Core */}
        <section
          className={`ocl-slide${activeIndex === 0 ? " is-active" : ""}`}
          aria-label="01 Horizon Core"
          aria-hidden={!isMobile && activeIndex !== 0 ? true : undefined}
          inert={!isMobile && activeIndex !== 0 ? true : undefined}
        >
          <img
            src={HERO_BG_SRC}
            alt=""
            width={1920}
            height={1080}
            fetchPriority="high"
            decoding="async"
            className="ocl-bg-plate"
          />
          <div className="ocl-hero-safe">
            <h1 className="ocl-h1">
              Execute AI agents anywhere,
              <em className="ocl-serif-italic">without limits.</em>
            </h1>
            <p className="ocl-sub">
              For the workflows you run, the infrastructure you scale, and the safety you demand. Deploy, secure, and inspect in one unified cloud kernel.
            </p>
            <div className="ocl-cta-row">
              <button
                type="button"
                className="ocl-pill-pri"
                onClick={() => {
                  if (needsOnboarding && onOpenOnboarding) onOpenOnboarding();
                  else if (isAuthenticated && onOpenDashboard) onOpenDashboard();
                  else onOpenAuth("signup");
                }}
              >
                <span>
                  {needsOnboarding
                    ? "Complete Profile"
                    : isAuthenticated
                      ? "Open Dashboard"
                      : "Launch ORBIT Cloud"}
                </span>
                <ArrowRight size={15} aria-hidden="true" />
              </button>
              <button
                type="button"
                className="ocl-pill-sec"
                onClick={() => goToSlide(1)}
              >
                Explore Architecture
              </button>
            </div>
          </div>
        </section>

        {/* Slide 02 — Execution Engine */}
        <section
          className={`ocl-slide${activeIndex === 1 ? " is-active" : ""}`}
          aria-label="02 Execution Engine"
          aria-hidden={!isMobile && activeIndex !== 1 ? true : undefined}
          inert={!isMobile && activeIndex !== 1 ? true : undefined}
        >
          <img
            src={SLIDE_BG_SRC}
            alt=""
            width={1920}
            height={1080}
            loading="lazy"
            decoding="async"
            className="ocl-bg-plate"
          />
          <div className="ocl-bg-scrim" aria-hidden="true" />
          <div className="ocl-slide-inner">
            <div className="ocl-two-col">
              <div>
                <span className="ocl-eyebrow">02 / Execution Engine</span>
                <h2 className="ocl-h2">Drop-in gateway. Kernel-grade durability.</h2>
                <p className="ocl-p">
                  Point any OpenAI-compatible client at ORBIT&apos;s Rust syscall boundary. Every step is fenced with monotonic attempt epochs and survives abrupt worker termination.
                </p>
                <div className="ocl-cta-row" style={{ justifyContent: "flex-start" }}>
                  <button
                    type="button"
                    className="ocl-pill-pri"
                    onClick={handlePrimaryCta}
                  >
                    <span>
                      {needsOnboarding
                        ? "Complete Profile"
                        : isAuthenticated
                          ? "Open Console"
                          : "Mint Scoped API Key"}
                    </span>
                    <ArrowRight size={15} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="ocl-pill-sec"
                    onClick={() => goToSlide(2)}
                  >
                    Inspect Safety Shield
                  </button>
                </div>
              </div>

              <div className="ocl-glass-panel">
                <div className="ocl-code-bar">
                  <div className="ocl-tabs" role="tablist" aria-label="Gateway SDK">
                    {(["python", "typescript", "curl"] as CodeLang[]).map((lang) => (
                      <button
                        key={lang}
                        type="button"
                        role="tab"
                        aria-selected={codeLang === lang}
                        className={`ocl-tab${codeLang === lang ? " is-active" : ""}`}
                        onClick={() => setCodeLang(lang)}
                      >
                        {lang === "typescript" ? "TypeScript" : lang === "python" ? "Python" : "cURL"}
                      </button>
                    ))}
                  </div>
                  <span style={{ fontSize: 11, color: "rgba(245,246,248,0.55)", fontFamily: "monospace" }}>
                    POST /v1/chat/completions
                  </span>
                </div>
                <pre className="ocl-pre">
                  <code>{GATEWAY_SNIPPETS[codeLang]}</code>
                </pre>
                <div className="ocl-epoch-strip">
                  <div>
                    <div className="ocl-epoch-val">183 ms</div>
                    <div className="ocl-epoch-lbl">Abrupt Failover</div>
                  </div>
                  <div>
                    <div className="ocl-epoch-val">39.18 MB</div>
                    <div className="ocl-epoch-lbl">126 Agents Idle</div>
                  </div>
                  <div>
                    <div className="ocl-epoch-val">120 / 120</div>
                    <div className="ocl-epoch-lbl">SIGKILL Recovery</div>
                  </div>
                </div>
              </div>
            </div>
          </div>
        </section>

        {/* Slide 03 — Safety Shield */}
        <section
          className={`ocl-slide${activeIndex === 2 ? " is-active" : ""}`}
          aria-label="03 Safety Shield"
          aria-hidden={!isMobile && activeIndex !== 2 ? true : undefined}
          inert={!isMobile && activeIndex !== 2 ? true : undefined}
        >
          <img
            src={SLIDE_BG_SRC}
            alt=""
            width={1920}
            height={1080}
            loading="lazy"
            decoding="async"
            className="ocl-bg-plate"
          />
          <div className="ocl-bg-scrim" aria-hidden="true" />
          <div className="ocl-slide-inner">
            <span className="ocl-eyebrow">03 / Safety Shield</span>
            <h2 className="ocl-h2" style={{ marginBottom: 24 }}>
              Zero-trust isolation from key vault to sandbox.
            </h2>
            <div className="ocl-card-grid-4">
              <article className="ocl-glass-card">
                <div className="ocl-card-metric">Streaming PII Masking</div>
                <div className="ocl-card-title">DPDP / GDPR / HIPAA Redaction</div>
                <div className="ocl-card-desc">
                  Scrubs sensitive tokens inline as [AADHAAR_REDACTED], [PAN_REDACTED], and [CARD_REDACTED] before prompts or logs leave the boundary.
                </div>
              </article>
              <article className="ocl-glass-card">
                <div className="ocl-card-metric">$0.00 Overshoot</div>
                <div className="ocl-card-title">Atomic NanoUsd Caps</div>
                <div className="ocl-card-desc">
                  Pre-reserves integer NanoUsd budgets before dispatch so concurrent loops halt cleanly at zero balance.
                </div>
              </article>
              <article className="ocl-glass-card">
                <div className="ocl-card-metric">OUTCOME_UNKNOWN</div>
                <div className="ocl-card-title">Fenced Side-Effect Ledger</div>
                <div className="ocl-card-desc">
                  Interrupted external tool calls pause for explicit human or MCP reconciliation—zero blind duplicate charges.
                </div>
              </article>
              <article className="ocl-glass-card">
                <div className="ocl-card-metric">Wasm / OCI + MCP</div>
                <div className="ocl-card-title">Sandboxed Tool Pinning</div>
                <div className="ocl-card-desc">
                  2.18 ms p50 Wasmtime sandboxes paired with SHA-256 MCP tool pinning and AES-256-GCM BYOK encryption.
                </div>
              </article>
            </div>
          </div>
        </section>

        {/* Slide 04 — Cloud Economics & Launch */}
        <section
          className={`ocl-slide${activeIndex === 3 ? " is-active" : ""}`}
          aria-label="04 Cloud Economics"
          aria-hidden={!isMobile && activeIndex !== 3 ? true : undefined}
          inert={!isMobile && activeIndex !== 3 ? true : undefined}
        >
          <img
            src={SLIDE_BG_SRC}
            alt=""
            width={1920}
            height={1080}
            loading="lazy"
            decoding="async"
            className="ocl-bg-plate"
          />
          <div className="ocl-bg-scrim" aria-hidden="true" />
          <div className="ocl-slide-inner">
            <div className="ocl-two-col">
              <div>
                <span className="ocl-eyebrow">04 / Cloud Economics</span>
                <h2 className="ocl-h2">Prepaid BYOK metering. Zero idle cost.</h2>
                <p className="ocl-p">
                  Bring your own OpenAI, Anthropic, Gemini, NVIDIA NIM, or OpenRouter keys. Pay only for active gateway calls and durable steps with INR (Razorpay/UPI + CGST invoices) or USD (Dodo MoR).
                </p>
                <div className="ocl-cta-row" style={{ justifyContent: "flex-start" }}>
                  <button
                    type="button"
                    className="ocl-pill-pri"
                    onClick={handlePrimaryCta}
                  >
                    <span>
                      {needsOnboarding
                        ? "Complete Profile"
                        : isAuthenticated
                          ? "Open Console"
                          : "Sign In / Start Free"}
                    </span>
                    <ArrowRight size={15} aria-hidden="true" />
                  </button>
                  <a
                    href={`${siteBaseUrl}/pricing/`}
                    className="ocl-pill-sec"
                  >
                    View Full Pricing
                  </a>
                </div>
              </div>

              <div className="ocl-card-grid-4">
                <article className="ocl-glass-card">
                  <div className="ocl-card-metric">$0 / mo</div>
                  <div className="ocl-card-title">Idle Agent Cost</div>
                  <div className="ocl-card-desc">No seat fees or idle container minimums.</div>
                </article>
                <article className="ocl-glass-card">
                  <div className="ocl-card-metric">$0.50 / 1k</div>
                  <div className="ocl-card-title">BYOK Gateway Calls</div>
                  <div className="ocl-card-desc">Exact 500,000 NanoUsd per governed call.</div>
                </article>
                <article className="ocl-glass-card">
                  <div className="ocl-card-metric">$25 / $100 / $500</div>
                  <div className="ocl-card-title">Global USD Packs</div>
                  <div className="ocl-card-desc">Instant provisioning via Dodo MoR.</div>
                </article>
                <article className="ocl-glass-card">
                  <div className="ocl-card-metric">₹2k / ₹8k / ₹40k</div>
                  <div className="ocl-card-title">India INR Packs</div>
                  <div className="ocl-card-desc">UPI &amp; cards via Razorpay with GST invoices.</div>
                </article>
              </div>
            </div>
          </div>
        </section>
      </div>

      {/* Bottom Obsidian Floor Strip */}
      <footer className="ocl-bottom-strip">
        <span className="ocl-proof-strip">
          6/6 PASS³ GAUNTLET · $0.00 OVERSHOOT · 0 DUPLICATE RECEIPTS · 24 LLM PROVIDERS
        </span>
        <div className="ocl-timeline" aria-live="polite">
          <span>{SLIDES[activeIndex].id}</span>
          <span className="ocl-timeline-bar" aria-hidden="true">
            <span
              className="ocl-timeline-fill"
              style={{ width: `${((activeIndex + 1) / SLIDES.length) * 100}%` }}
            />
          </span>
          <span>04</span>
          <span>·</span>
          <span>
            {SLIDES[activeIndex].id} / {SLIDES[activeIndex].label}
          </span>
        </div>
      </footer>
    </div>
    </div>

    {/* Moving Horizontal Ecosystem Strip */}
    <section className="ocl-marquee-band" aria-label="Supported LLM providers and runtimes">
      <div className="ocl-marquee-mask">
        <div className="ocl-marquee-track">
          {[0, 1].map((dup) => (
            <div key={dup} className="ocl-marquee-group" aria-hidden={dup === 1}>
              {MARQUEE_ITEMS.map((item) => (
                <span
                  key={`${dup}-${item.name}`}
                  className={`ocl-marquee-item${item.mono ? " ocl-marquee-item--mono" : ""}`}
                >
                  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" aria-hidden="true">
                    <circle cx="12" cy="12" r="8.5" stroke="currentColor" strokeWidth="1.6" />
                    <circle cx="12" cy="12" r="2.5" fill="currentColor" />
                  </svg>
                  <span>{item.name}</span>
                </span>
              ))}
            </div>
          ))}
        </div>
      </div>
    </section>

    {/* Interactive Kernel Architecture Section */}
    <section className="ocl-arch-band" aria-label="ORBIT Cloud runtime guarantees">
      <div className="ocl-arch-inner">
        <div className="ocl-arch-head">
          <div>
            <span className="ocl-eyebrow">Kernel Runtime Guarantees</span>
            <h2 className="ocl-h2" style={{ marginBottom: 6 }}>
              Built for production agents, not demos.
            </h2>
            <p className="ocl-p" style={{ marginBottom: 0 }}>
              Every inference call, tool invocation, and credit reservation is enforced inside orbitd.
            </p>
          </div>
          <Magnet padding={48} magnetStrength={2.8} maxOffset={8}>
            <button
              type="button"
              className="ocl-pill-pri"
              onClick={handlePrimaryCta}
            >
              <span>
                {needsOnboarding
                  ? "Complete Profile"
                  : isAuthenticated
                    ? "Open Console"
                    : "Launch ORBIT Cloud"}
              </span>
              <ArrowRight size={15} aria-hidden="true" />
            </button>
          </Magnet>
        </div>

        <div className="ocl-arch-grid">
          <SpotlightCard
            theme="dark"
            spotlightColor="#e5984b"
            intensity={0.18}
            borderGlow={0.45}
            className="ocl-arch-card"
          >
            <div className="ocl-arch-card-body">
              <span className="ocl-arch-icon" aria-hidden="true">
                <Lock size={16} />
              </span>
              <h3>Zero-Knowledge BYOK Vault</h3>
              <p>
                24 built-in LLM providers encrypted per tenant with AES-256-GCM. Keys never touch worker env vars or prompts.
              </p>
            </div>
          </SpotlightCard>

          <SpotlightCard
            theme="dark"
            spotlightColor="#e5984b"
            intensity={0.18}
            borderGlow={0.45}
            className="ocl-arch-card"
          >
            <div className="ocl-arch-card-body">
              <span className="ocl-arch-icon" aria-hidden="true">
                <ShieldCheck size={16} />
              </span>
              <h3>Fenced Side-Effect Ledger</h3>
              <p>
                Monotonic attempt_epoch fencing and OUTCOME_UNKNOWN reconciliation prevent blind duplicate external charges.
              </p>
            </div>
          </SpotlightCard>

          <SpotlightCard
            theme="dark"
            spotlightColor="#e5984b"
            intensity={0.18}
            borderGlow={0.45}
            className="ocl-arch-card"
          >
            <div className="ocl-arch-card-body">
              <span className="ocl-arch-icon" aria-hidden="true">
                <Cpu size={16} />
              </span>
              <h3>Streamable HTTP MCP</h3>
              <p>
                Connect Claude, Cursor, or Windsurf to POST /api/mcp with scoped orb_... tokens and atomic NanoUsd budgets.
              </p>
            </div>
          </SpotlightCard>
        </div>
      </div>
    </section>

    {/* B2B Footer (Matched to site/ BaseLayout) */}
    <footer className="ocl-b2b-footer">
      <div className="ocl-b2b-footer-inner">
        <div className="ocl-b2b-footer-grid">
          <div>
            <a className="ocl-b2b-brand-mark" href={`${siteBaseUrl}/`}>
              ORBIT
            </a>
            <p className="ocl-b2b-brand-desc">
              Zero-trust userspace Rust execution kernel for autonomous AI agents.
            </p>
          </div>

          <div>
            <div className="ocl-b2b-col-title">PRODUCT</div>
            <ul className="ocl-b2b-list">
              <li><a href={`${siteBaseUrl}/`}>Home</a></li>
              <li><a href={`${siteBaseUrl}/blogs/`}>Blogs</a></li>
              <li><a href={`${siteBaseUrl}/pricing/`}>Pricing</a></li>
              <li><a href={`${siteBaseUrl}/contact/`}>Contact</a></li>
              <li>
                <button type="button" onClick={() => onOpenAuth("signup")}>
                  Launch Cloud
                </button>
              </li>
            </ul>
          </div>

          <div>
            <div className="ocl-b2b-col-title">RESOURCES</div>
            <ul className="ocl-b2b-list">
              <li><a href={`${siteBaseUrl}/about/`}>About</a></li>
              <li><a href={`${siteBaseUrl}/compliance/`}>Security</a></li>
              <li><a href={`${siteBaseUrl}/status/`}>Status</a></li>
              <li><a href={`${siteBaseUrl}/benchmarks/`}>Benchmarks</a></li>
              <li>
                <button type="button" onClick={onOpenDocs}>
                  Documentation
                </button>
              </li>
            </ul>
          </div>

          <div>
            <div className="ocl-b2b-col-title">LEGAL</div>
            <ul className="ocl-b2b-list">
              <li><a href={`${siteBaseUrl}/terms/`}>Terms of Service</a></li>
              <li><a href={`${siteBaseUrl}/privacy/`}>Privacy Policy</a></li>
              <li><a href={`${siteBaseUrl}/refund-policy/`}>Refund Policy</a></li>
              <li><a href={`${siteBaseUrl}/shipping-policy/`}>Digital Delivery</a></li>
              <li><a href={`${siteBaseUrl}/aup/`}>AUP</a></li>
              <li><a href={`${siteBaseUrl}/dpa/`}>DPA</a></li>
            </ul>
          </div>
        </div>

        <div className="ocl-b2b-bottom">
          <span>Copyright &copy; 2026 ORBIT Systems. All rights reserved.</span>
        </div>
      </div>
      <div className="ocl-b2b-watermark" aria-hidden="true">ORBIT</div>
    </footer>
    </div>
  );
}
