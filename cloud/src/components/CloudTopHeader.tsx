import React from "react";
import { Search } from "lucide-react";
import { ThemeToggle } from "./ThemeToggle";

export type CloudTopHeaderActive = "platform" | "docs" | "pricing" | "use-cases" | "resources";

export interface CloudTopHeaderProps {
  siteBaseUrl: string;
  active?: CloudTopHeaderActive;
  transparentOverHero?: boolean;
  isScrolled?: boolean;
  onGoHome: () => void;
  onOpenDocs: () => void;
  onOpenUseCases?: () => void;
  onSearchClick?: () => void;
  ctaLabel: string;
  onCtaClick: () => void;
  rightExtra?: React.ReactNode;
}

export function CloudTopHeader({
  siteBaseUrl,
  active,
  transparentOverHero = false,
  isScrolled = false,
  onGoHome,
  onOpenDocs,
  onOpenUseCases,
  onSearchClick,
  ctaLabel,
  onCtaClick,
  rightExtra,
}: CloudTopHeaderProps) {
  const headerClass = [
    "cloud-top-header",
    transparentOverHero && !isScrolled ? "is-hero-transparent" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <header className={headerClass}>
      <div className="cloud-top-left">
        <button
          type="button"
          className="cloud-top-brand"
          onClick={onGoHome}
          aria-label="ORBIT Cloud Home"
        >
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
            <circle cx="12" cy="12" r="9.5" stroke="currentColor" strokeWidth="1.5" />
            <circle cx="12" cy="12" r="5" stroke="var(--accent-emerald-bright)" strokeWidth="1.5" />
            <circle cx="12" cy="12" r="1.75" fill="currentColor" />
          </svg>
          <span className="cloud-top-wordmark">ORBIT</span>
        </button>
      </div>

      <nav className="cloud-top-center" aria-label="Primary site navigation">
        <a
          href={`${siteBaseUrl}/`}
          className={`cloud-nav-link${active === "platform" ? " is-active" : ""}`}
          aria-current={active === "platform" ? "page" : undefined}
        >
          Platform
        </a>
        <button
          type="button"
          className={`cloud-nav-link${active === "docs" ? " is-active" : ""}`}
          aria-current={active === "docs" ? "page" : undefined}
          onClick={onOpenDocs}
        >
          Docs
        </button>
        <a
          href={`${siteBaseUrl}/pricing/`}
          className={`cloud-nav-link${active === "pricing" ? " is-active" : ""}`}
          aria-current={active === "pricing" ? "page" : undefined}
        >
          Pricing
        </a>
        {onOpenUseCases ? (
          <button
            type="button"
            className={`cloud-nav-link${active === "use-cases" ? " is-active" : ""}`}
            aria-current={active === "use-cases" ? "page" : undefined}
            onClick={onOpenUseCases}
          >
            Use Cases
          </button>
        ) : (
          <a
            href="/app/use-cases"
            className={`cloud-nav-link${active === "use-cases" ? " is-active" : ""}`}
            aria-current={active === "use-cases" ? "page" : undefined}
          >
            Use Cases
          </a>
        )}
        <a
          href={`${siteBaseUrl}/blogs/`}
          className={`cloud-nav-link${active === "resources" ? " is-active" : ""}`}
          aria-current={active === "resources" ? "page" : undefined}
        >
          Resources
        </a>
      </nav>

      <div className="cloud-top-right">
        {onSearchClick && (
          <button
            type="button"
            className="cloud-top-icon-btn"
            onClick={onSearchClick}
            aria-label="Search documentation"
            title="Search documentation (Ctrl+K)"
          >
            <Search size={15} strokeWidth={1.75} aria-hidden="true" />
          </button>
        )}
        <ThemeToggle />
        <button type="button" className="cloud-top-cta" onClick={onCtaClick}>
          {ctaLabel}
        </button>
        {rightExtra}
      </div>
    </header>
  );
}
