import React, { useEffect, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  ArrowLeft,
  BarChart3,
  Bell,
  Cpu,
  CreditCard,
  FolderKanban,
  Home,
  KeyRound,
  Lock,
  LogOut,
  Menu,
  Plug,
  Settings,
  Shield,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  User,
  Users,
  Wallet,
  X,
} from "lucide-react";

import { SectionErrorBoundary } from "./SectionErrorBoundary";

export type AccountNavKey =
  | "profile"
  | "dashboard"
  | "console"
  | "runs"
  | "approvals"
  | "api-keys"
  | "provider-keys"
  | "projects"
  | "mcp"
  | "guardrails"
  | "credits"
  | "billing"
  | "members"
  | "general"
  | "security"
  | "notifications"
  | "privacy";

export interface AccountWorkspaceItem {
  tenant_id: string;
  role: string;
  is_personal: boolean;
  workspace_name?: string;
}

export interface AccountLayoutProps {
  activeNav: AccountNavKey;
  onSelectNav: (key: AccountNavKey) => void;
  onGoHome: () => void;
  onSignOut: () => void;
  fullName: string;
  email: string;
  avatarUrl?: string | null;
  accountType: "individual" | "organization";
  workspaceName: string;
  organizationName?: string;
  tenantId: string;
  memberCount: number;
  pendingApprovalsCount?: number;
  streamConnected?: boolean;
  workspaces: AccountWorkspaceItem[];
  activeWorkspaceId: string;
  onSwitchWorkspace: (tenantId: string) => void;
  balanceLabel?: string;
  advancedMode?: boolean;
  onToggleAdvancedMode?: () => void;
  reconnectingBanner?: { retryInSecs: number; onRetryNow: () => void } | null;
  children: React.ReactNode;
}

const NAV_TITLES: Record<AccountNavKey, string> = {
  profile: "PROFILE",
  dashboard: "DASHBOARD",
  console: "CONSOLE",
  runs: "LIVE RUNS",
  approvals: "APPROVALS",
  "api-keys": "API KEYS",
  "provider-keys": "PROVIDER KEYS",
  projects: "PROJECTS",
  mcp: "MCP CONNECT",
  guardrails: "GUARDRAILS",
  credits: "USAGE CREDITS",
  billing: "PLAN & BILLING",
  members: "MEMBERS",
  general: "GENERAL",
  security: "SECURITY",
  notifications: "NOTIFICATIONS",
  privacy: "PRIVACY & DPDP",
};

export function AccountLayout({
  activeNav,
  onSelectNav,
  onGoHome,
  onSignOut,
  fullName,
  email,
  avatarUrl,
  accountType,
  workspaceName,
  organizationName,
  tenantId,
  memberCount,
  pendingApprovalsCount = 0,
  streamConnected = false,
  workspaces,
  activeWorkspaceId,
  onSwitchWorkspace,
  balanceLabel,
  advancedMode,
  onToggleAdvancedMode,
  reconnectingBanner,
  children,
}: AccountLayoutProps) {
  const [drawerOpen, setDrawerOpen] = useState(false);
  const menuTriggerRef = useRef<HTMLButtonElement | null>(null);
  const wasDrawerOpenRef = useRef(false);

  useEffect(() => {
    const onEsc = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setDrawerOpen(false);
      }
    };
    document.addEventListener("keydown", onEsc);
    return () => {
      document.removeEventListener("keydown", onEsc);
    };
  }, []);

  useEffect(() => {
    if (wasDrawerOpenRef.current && !drawerOpen) {
      menuTriggerRef.current?.focus();
    }
    wasDrawerOpenRef.current = drawerOpen;
  }, [drawerOpen]);

  const handleSidebarKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
    const buttons = Array.from(
      e.currentTarget.querySelectorAll<HTMLButtonElement>("button.acct-nav-item:not(:disabled)"),
    );
    if (buttons.length === 0) return;
    const currentIdx = buttons.indexOf(document.activeElement as HTMLButtonElement);
    e.preventDefault();
    let nextIdx = 0;
    if (e.key === "ArrowDown") nextIdx = currentIdx < buttons.length - 1 ? currentIdx + 1 : 0;
    else if (e.key === "ArrowUp") nextIdx = currentIdx > 0 ? currentIdx - 1 : buttons.length - 1;
    else if (e.key === "Home") nextIdx = 0;
    else if (e.key === "End") nextIdx = buttons.length - 1;
    buttons[nextIdx]?.focus();
  };

  const initials =
    (fullName || email || "OR")
      .trim()
      .split(/\s+/)
      .slice(0, 2)
      .map((p) => p[0]?.toUpperCase() ?? "")
      .join("") || "OR";

  const wsDisplay = (
    (accountType === "organization" && organizationName?.trim()) ||
    workspaceName ||
    "ORBIT WORKSPACE"
  ).toUpperCase();
  const wsMonogram = wsDisplay.replace(/[^A-Z0-9]/g, "").slice(0, 1) || "O";
  const currentWs = workspaces.find((w) => w.tenant_id === (activeWorkspaceId || tenantId));
  const wsRole = (currentWs?.role || "owner").toUpperCase();
  const wsSublabel = `${accountType === "organization" ? "ORGANIZATION" : "INDIVIDUAL"} · ${wsRole}`;

  const handleNavClick = (key: AccountNavKey) => {
    setDrawerOpen(false);
    onSelectNav(key);
  };

  const navGroups: {
    heading: string;
    items: { key: AccountNavKey; label: string; icon: React.ReactNode; badge?: number; liveDot?: boolean }[];
  }[] = [
    {
      heading: "WORKSPACE",
      items: [
        { key: "profile", label: "Profile", icon: <User size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "dashboard", label: "Dashboard", icon: <BarChart3 size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "console", label: "Console", icon: <Terminal size={15} strokeWidth={1.6} aria-hidden="true" /> },
        {
          key: "runs",
          label: "Live runs",
          icon: <Activity size={15} strokeWidth={1.6} aria-hidden="true" />,
          liveDot: streamConnected,
        },
        {
          key: "approvals",
          label: "Approvals",
          icon: <ShieldAlert size={15} strokeWidth={1.6} aria-hidden="true" />,
          badge: pendingApprovalsCount > 0 ? pendingApprovalsCount : undefined,
        },
      ],
    },
    {
      heading: "DEVELOPER & KEYS",
      items: [
        { key: "api-keys", label: "API keys", icon: <KeyRound size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "provider-keys", label: "Provider keys", icon: <Cpu size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "projects", label: "Projects", icon: <FolderKanban size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "mcp", label: "MCP connect", icon: <Plug size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "guardrails", label: "Guardrails", icon: <ShieldCheck size={15} strokeWidth={1.6} aria-hidden="true" /> },
      ],
    },
    {
      heading: "BILLING & TEAM",
      items: [
        { key: "credits", label: "Usage credits", icon: <Wallet size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "billing", label: "Plan & billing", icon: <CreditCard size={15} strokeWidth={1.6} aria-hidden="true" /> },
        {
          key: "members",
          label: "Members",
          icon: <Users size={15} strokeWidth={1.6} aria-hidden="true" />,
          badge: memberCount,
        },
      ],
    },
    {
      heading: "ACCOUNT",
      items: [
        { key: "general", label: "General", icon: <Settings size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "security", label: "Security", icon: <Lock size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "notifications", label: "Notifications", icon: <Bell size={15} strokeWidth={1.6} aria-hidden="true" /> },
        { key: "privacy", label: "Privacy & DPDP", icon: <Shield size={15} strokeWidth={1.6} aria-hidden="true" /> },
      ],
    },
  ];

  const renderSidebarBody = () => (
    <div className="acct-rail-inner">
      <div className="acct-rail-scroll" onKeyDown={handleSidebarKeyDown}>
        <div className="acct-ws-card">
          <div className="acct-ws-monogram" aria-hidden="true">
            {wsMonogram}
          </div>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div className="acct-ws-name">{wsDisplay}</div>
            <div className="acct-ws-sub">{wsSublabel}</div>
          </div>
          {workspaces.length > 1 && (
            <select
              aria-label="Switch workspace"
              className="acct-ws-select"
              value={activeWorkspaceId || tenantId}
              onChange={(e) => onSwitchWorkspace(e.target.value)}
            >
              {workspaces.map((w) => (
                <option key={w.tenant_id} value={w.tenant_id}>
                  {w.is_personal ? `Personal (${w.tenant_id})` : `${w.tenant_id} (${w.role})`}
                </option>
              ))}
            </select>
          )}
        </div>

        {navGroups.map((group) => (
          <div key={group.heading} className="acct-rail-group">
            <div className="acct-rail-heading">{group.heading}</div>
            <nav aria-label={group.heading} className="acct-rail-list">
              {group.items.map((item) => {
                const isActive = activeNav === item.key;
                return (
                  <button
                    key={item.key}
                    type="button"
                    className={`acct-nav-item ${isActive ? "is-active" : ""}`}
                    aria-current={isActive ? "page" : undefined}
                    onClick={() => handleNavClick(item.key)}
                  >
                    <span className="acct-nav-icon">{item.icon}</span>
                    <span style={{ flex: 1, textAlign: "left" }}>{item.label}</span>
                    {item.liveDot && (
                      <span
                        aria-label="Live stream connected"
                        style={{
                          width: 7,
                          height: 7,
                          borderRadius: "50%",
                          background: "#4ADE80",
                        }}
                      />
                    )}
                    {typeof item.badge === "number" && (
                      <span className="acct-nav-badge mono">{item.badge}</span>
                    )}
                  </button>
                );
              })}
            </nav>
          </div>
        ))}
      </div>

      <div className="acct-rail-footer">
        <button
          type="button"
          className="acct-nav-item"
          onClick={() => {
            setDrawerOpen(false);
            onGoHome();
          }}
        >
          <span className="acct-nav-icon">
            <Home size={15} strokeWidth={1.6} aria-hidden="true" />
          </span>
          <span>&larr; Cloud Home</span>
        </button>
        <button
          type="button"
          className="acct-nav-item acct-signout-btn"
          onClick={() => {
            setDrawerOpen(false);
            onSignOut();
          }}
        >
          <span className="acct-nav-icon">
            <LogOut size={15} strokeWidth={1.6} aria-hidden="true" />
          </span>
          <span>Sign out</span>
        </button>
      </div>
    </div>
  );

  return (
    <div className="acct-shell">
      <a href="#account-main-content" className="acct-skip-link">
        Skip to main content
      </a>
      <header className="acct-topbar">
        <div className="acct-topbar-left">
          <button
            ref={menuTriggerRef}
            type="button"
            className="acct-mobile-menu-btn"
            aria-label={drawerOpen ? "Close navigation menu" : "Open navigation menu"}
            aria-expanded={drawerOpen}
            onClick={() => setDrawerOpen((v) => !v)}
          >
            {drawerOpen ? <X size={18} /> : <Menu size={18} />}
          </button>

          <button
            type="button"
            className="acct-brand-btn"
            onClick={onGoHome}
            aria-label="ORBIT Cloud Home"
          >
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
              <circle cx="12" cy="12" r="9.5" stroke="#F4EAD5" strokeWidth="1.5" />
              <circle cx="12" cy="12" r="5.2" stroke="#E5A95C" strokeWidth="1.5" />
              <circle cx="12" cy="12" r="1.8" fill="#F4EAD5" />
            </svg>
            <span className="acct-brand-wordmark">ORBIT</span>
          </button>

          <span className="acct-topbar-divider" aria-hidden="true" />

          <span className="acct-breadcrumb mono">{NAV_TITLES[activeNav]}</span>
          {import.meta.env.VITE_APP_ENV === "staging" ? (
            <span
              className="mono"
              style={{
                fontSize: 10,
                fontWeight: 700,
                letterSpacing: "0.08em",
                padding: "2px 7px",
                borderRadius: 999,
                background: "rgba(229, 152, 75, 0.16)",
                border: "1px solid rgba(229, 152, 75, 0.45)",
                color: "#E5A95C",
              }}
            >
              STAGING
            </span>
          ) : null}
        </div>

        <nav className="acct-topbar-nav" aria-label="Quick workspace navigation">
          {(
            [
              ["profile", "Profile"],
              ["dashboard", "Dashboard"],
              ["console", "Console"],
              ["api-keys", "API Keys"],
              ["credits", "Credits"],
            ] as const
          ).map(([key, label]) => {
            const isCurrent = activeNav === key;
            return (
              <button
                key={key}
                type="button"
                className={`acct-topbar-nav-link ${isCurrent ? "is-active" : ""}`}
                aria-current={isCurrent ? "page" : undefined}
                onClick={() => handleNavClick(key)}
              >
                {label}
              </button>
            );
          })}
        </nav>

        <div className="acct-topbar-right">
          {typeof advancedMode === "boolean" && onToggleAdvancedMode && (
            <button
              type="button"
              role="switch"
              aria-checked={advancedMode}
              onClick={onToggleAdvancedMode}
              className="acct-mode-pill mono"
            >
              {advancedMode ? "Advanced" : "Simple"}
            </button>
          )}
          {balanceLabel && (
            <button
              type="button"
              className="acct-balance-pill mono"
              onClick={() => handleNavClick("credits")}
              title="Open Usage credits"
            >
              {balanceLabel}
            </button>
          )}
          <button type="button" className="acct-home-btn" onClick={onGoHome}>
            <ArrowLeft size={13} strokeWidth={1.7} aria-hidden="true" />
            <span>CLOUD HOME</span>
          </button>

          <button
            type="button"
            className="acct-avatar-btn"
            aria-label="Open Profile"
            title={[fullName, email].filter(Boolean).join(" · ") || "Profile"}
            onClick={() => handleNavClick("profile")}
          >
            {avatarUrl ? (
              <img src={avatarUrl} alt="" className="acct-avatar-img" />
            ) : (
              <span>{initials}</span>
            )}
          </button>
        </div>
      </header>

      <div className="acct-body">
        <aside className="acct-sidebar-desktop" aria-label="Account navigation">
          {renderSidebarBody()}
        </aside>

        {drawerOpen && (
          <div className="acct-drawer-backdrop" onClick={() => setDrawerOpen(false)}>
            <aside
              role="dialog"
              aria-modal="true"
              className="acct-drawer-panel"
              aria-label="Account navigation"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="acct-drawer-header">
                <span className="acct-brand-wordmark">ORBIT</span>
                <button
                  type="button"
                  className="acct-mobile-menu-btn"
                  aria-label="Close navigation menu"
                  onClick={() => setDrawerOpen(false)}
                >
                  <X size={18} />
                </button>
              </div>
              {renderSidebarBody()}
            </aside>
          </div>
        )}

        <main className="acct-main" id="account-main-content" tabIndex={-1}>
          <div className="acct-main-inner">
            {reconnectingBanner && (
              <div role="status" aria-live="polite" className="acct-reconnect-banner">
                <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                  <AlertTriangle size={15} color="#E5A95C" aria-hidden="true" />
                  <span>
                    Reconnecting to ORBIT backend&hellip; Retrying in{" "}
                    <span className="mono">{reconnectingBanner.retryInSecs}s</span>
                  </span>
                </div>
                <button
                  type="button"
                  className="acct-hairline-btn"
                  onClick={reconnectingBanner.onRetryNow}
                >
                  Retry Now
                </button>
              </div>
            )}
            <SectionErrorBoundary resetKey={activeNav}>
            <div key={activeNav} className="acct-section-enter">
              {children}
            </div>
          </SectionErrorBoundary>
          </div>
        </main>
      </div>
    </div>
  );
}
