import { ArrowRight, KeyRound, Lock, ShieldCheck } from "lucide-react";
import DotGrid from "./reactbits/DotGrid";
import Magnet from "./reactbits/Magnet";
import SpotlightCard from "./reactbits/SpotlightCard";
import "./OrbitCloudLanding.css";

interface OrbitCloudLandingProps {
  siteBaseUrl: string;
  onOpenAuth: (mode?: "signin" | "signup") => void;
  onOpenDocs: () => void;
}

export function OrbitCloudLanding({ siteBaseUrl, onOpenAuth, onOpenDocs }: OrbitCloudLandingProps) {
  return (
    <div className="ocl-page">
      <div className="ocl-dot-layer" aria-hidden="true">
        <DotGrid
          dotSize={3}
          gap={24}
          baseColor="#ffffff"
          activeColor="#d95d24"
          proximity={110}
          strength={16}
          opacity={0.14}
          fade={0.3}
          clickShock={false}
        />
      </div>

      <header className="ocl-nav">
        <a href={`${siteBaseUrl}/`} className="ocl-brand">
          <span className="ocl-brand-mark" aria-hidden="true">
            <Lock size={15} />
          </span>
          <span>ORBIT CLOUD</span>
        </a>

        <nav className="ocl-nav-actions" aria-label="ORBIT Cloud navigation">
          <a href={`${siteBaseUrl}/pricing/`} className="ocl-nav-link">
            Pricing
          </a>
          <button type="button" className="ocl-nav-link" onClick={onOpenDocs}>
            Docs
          </button>
          <button type="button" className="ocl-nav-link" onClick={() => onOpenAuth("signin")}>
            Sign In
          </button>
          <button type="button" className="ocl-nav-cta" onClick={() => onOpenAuth("signup")}>
            Get Started
          </button>
        </nav>
      </header>

      <main className="ocl-main">
        <div className="ocl-hero">
          <span className="ocl-badge">BYOK Multi-Provider Execution Kernel</span>
          <h1 className="ocl-h1">Govern every AI agent. Own every API key.</h1>
          <p className="ocl-sub">
            Run autonomous agents through ORBIT&apos;s Rust syscall boundary with per-tenant AES-256-GCM BYOK encryption, atomic NanoUsd spend caps, and $0 idle cost.
          </p>
          <div className="ocl-cta-row">
            <Magnet padding={52} magnetStrength={3.2} maxOffset={10}>
              <button type="button" className="ocl-btn-pri" onClick={() => onOpenAuth("signup")}>
                <span>Launch Cloud Workspace</span>
                <ArrowRight size={16} aria-hidden="true" />
              </button>
            </Magnet>
            <button type="button" className="ocl-btn-sec" onClick={() => onOpenAuth("signin")}>
              Sign In to Existing Account
            </button>
          </div>
        </div>

        <section className="ocl-grid" aria-label="ORBIT Cloud capabilities">
          <SpotlightCard
            theme="light"
            spotlightColor="#d95d24"
            intensity={0.16}
            borderGlow={0.5}
            className="ocl-spotlight-card"
          >
            <article className="ocl-card-inner">
              <span className="ocl-card-icon" aria-hidden="true">
                <Lock size={16} />
              </span>
              <h2>AES-256-GCM BYOK Vault</h2>
              <p>
                Encrypt your OpenAI, Anthropic, Gemini, NVIDIA NIM, or OpenRouter keys per tenant. Raw keys never enter worker env vars or prompts.
              </p>
            </article>
          </SpotlightCard>

          <SpotlightCard
            theme="light"
            spotlightColor="#d95d24"
            intensity={0.16}
            borderGlow={0.5}
            className="ocl-spotlight-card"
          >
            <article className="ocl-card-inner">
              <span className="ocl-card-icon" aria-hidden="true">
                <ShieldCheck size={16} />
              </span>
              <h2>$0.00 Budget Overshoot</h2>
              <p>
                Pre-reserve integer NanoUsd budgets atomically before dispatch with prepaid INR (UPI/GST) &amp; USD credit packs and zero monthly lock-in.
              </p>
            </article>
          </SpotlightCard>

          <SpotlightCard
            theme="light"
            spotlightColor="#d95d24"
            intensity={0.16}
            borderGlow={0.5}
            className="ocl-spotlight-card"
          >
            <article className="ocl-card-inner">
              <span className="ocl-card-icon" aria-hidden="true">
                <KeyRound size={16} />
              </span>
              <h2>Scoped Keys &amp; Streamable MCP</h2>
              <p>
                Mint tenant-isolated <code>orb_...</code> API keys in 60 seconds and connect Claude Code, Cursor, or any OpenAI-compatible SDK.
              </p>
            </article>
          </SpotlightCard>
        </section>
      </main>
    </div>
  );
}
