import React, { useEffect, useRef, useState } from "react";
import {
  Activity,
  BarChart3,
  Cpu,
  CreditCard,
  FolderKanban,
  Home,
  KeyRound,
  LogOut,
  Menu,
  PanelLeftClose,
  PanelLeftOpen,
  Plug,
  Search,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  User,
  Users,
  Wallet,
  X,
  AlertTriangle,
} from "lucide-react";

import { CommandSearchModal, type CommandSearchWorkspaceItem } from "./CommandSearchModal";
import { ConfirmActionModal } from "./ConfirmActionModal";
import { OrbitB2BFooter } from "./OrbitB2BFooter";
import { SectionErrorBoundary } from "./SectionErrorBoundary";
import { ThemeToggle } from "./ThemeToggle";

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
  searchWorkspaceItems?: CommandSearchWorkspaceItem[];
  children: React.ReactNode;
}

const NAV_BREADCRUMBS: Record<AccountNavKey, string> = {
  dashboard: "Dashboard",
  console: "Console",
  runs: "Live runs",
  approvals: "Approvals",
  projects: "Projects",
  "api-keys": "API keys",
  "provider-keys": "Provider keys",
  mcp: "MCP connect",
  guardrails: "Guardrails",
  credits: "Usage credits",
  billing: "Plan & invoices",
  members: "Members",
  profile: "Profile",
  general: "Profile / General",
  security: "Profile / Security",
  notifications: "Profile / Notifications",
  privacy: "Profile / Privacy & DPDP",
};

const PROFILE_SUB_KEYS = new Set<AccountNavKey>([
  "profile",
  "general",
  "security",
  "notifications",
  "privacy",
]);

const PROFILE_SUB_TABS: { key: AccountNavKey; label: string }[] = [
  { key: "profile", label: "Profile" },
  { key: "general", label: "General" },
  { key: "security", label: "Security" },
  { key: "notifications", label: "Notifications" },
  { key: "privacy", label: "Privacy & DPDP" },
];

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
  searchWorkspaceItems,
  children,
}: AccountLayoutProps) {
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    if (typeof window === "undefined") return false;
    try {
      return window.localStorage.getItem("orbit-sidebar-collapsed") === "true";
    } catch {
      return false;
    }
  });
  const toggleSidebarCollapsed = () => {
    setSidebarCollapsed((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem("orbit-sidebar-collapsed", String(next));
      } catch {
        // Storage unavailable
      }
      return next;
    });
  };
  const [avatarMenuOpen, setAvatarMenuOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [confirmSignOutOpen, setConfirmSignOutOpen] = useState(false);
  const searchTriggerRef = useRef<HTMLButtonElement | null>(null);
  const menuTriggerRef = useRef<HTMLButtonElement | null>(null);
  const avatarMenuRef = useRef<HTMLDivElement | null>(null);
  const wasDrawerOpenRef = useRef(false);

  useEffect(() => {
    const onEsc = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setSearchOpen((v) => !v);
        return;
      }
      if (e.key === "Escape") {
        setDrawerOpen(false);
        setAvatarMenuOpen(false);
        setSearchOpen(false);
      }
    };
    const onDocClick = (e: MouseEvent) => {
      if (
        avatarMenuRef.current &&
        !avatarMenuRef.current.contains(e.target as Node)
      ) {
        setAvatarMenuOpen(false);
      }
    };
    document.addEventListener("keydown", onEsc);
    document.addEventListener("mousedown", onDocClick);
    return () => {
      document.removeEventListener("keydown", onEsc);
      document.removeEventListener("mousedown", onDocClick);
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

  const showProfileSubTabs = PROFILE_SUB_KEYS.has(activeNav);
  const subTabs = showProfileSubTabs ? PROFILE_SUB_TABS : undefined;

  const navGroups: {
    heading: string;
    items: {
      key: AccountNavKey;
      label: string;
      icon: React.ReactNode;
      badge?: number;
      badgeTone?: "amber" | "neutral";
      liveDot?: boolean;
    }[];
  }[] = [
    {
      heading: "Monitor",
      items: [
        {
          key: "dashboard",
          label: "Dashboard",
          icon: <BarChart3 size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
        {
          key: "console",
          label: "Console",
          icon: <Terminal size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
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
          badgeTone: "amber",
        },
      ],
    },
    {
      heading: "Build & Keys",
      items: [
        {
          key: "projects",
          label: "Projects",
          icon: <FolderKanban size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
        {
          key: "api-keys",
          label: "API keys",
          icon: <KeyRound size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
        {
          key: "provider-keys",
          label: "Provider keys",
          icon: <Cpu size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
        {
          key: "mcp",
          label: "MCP connect",
          icon: <Plug size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
        {
          key: "guardrails",
          label: "Guardrails",
          icon: <ShieldCheck size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
      ],
    },
    {
      heading: "Billing & Team",
      items: [
        {
          key: "credits",
          label: "Usage credits",
          icon: <Wallet size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
        {
          key: "billing",
          label: "Plan & invoices",
          icon: <CreditCard size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
        {
          key: "members",
          label: "Members",
          icon: <Users size={15} strokeWidth={1.6} aria-hidden="true" />,
          badge: memberCount,
          badgeTone: "neutral",
        },
        {
          key: "profile",
          label: "Profile",
          icon: <User size={15} strokeWidth={1.6} aria-hidden="true" />,
        },
      ],
    },
  ];

  const renderSidebarBody = () => (
    <div className="acct-rail-inner">
      <div className="acct-rail-scroll" onKeyDown={handleSidebarKeyDown}>
        <div className="acct-ws-header-row">
          <div className="acct-ws-card" title={wsDisplay}>
            <div className="acct-ws-monogram" aria-hidden="true">
              {wsMonogram}
            </div>
            <div className="acct-ws-meta" style={{ minWidth: 0, flex: 1 }}>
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
          <button
            type="button"
            className="acct-collapse-btn"
            onClick={toggleSidebarCollapsed}
            aria-label={sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
            aria-expanded={!sidebarCollapsed}
            title={sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
          >
            {sidebarCollapsed ? (
              <PanelLeftOpen size={15} strokeWidth={1.75} aria-hidden="true" />
            ) : (
              <PanelLeftClose size={15} strokeWidth={1.75} aria-hidden="true" />
            )}
          </button>
        </div>

        {navGroups.map((group) => (
          <div key={group.heading} className="acct-rail-group">
            <div className="acct-rail-heading">{group.heading}</div>
            <nav aria-label={group.heading} className="acct-rail-list">
              {group.items.map((item) => {
                const isActive =
                  activeNav === item.key ||
                  (item.key === "profile" && PROFILE_SUB_KEYS.has(activeNav));
                return (
                  <button
                    key={item.key}
                    type="button"
                    className={`acct-nav-item ${isActive ? "is-active" : ""}`}
                    aria-current={isActive ? "page" : undefined}
                    aria-label={sidebarCollapsed ? item.label : undefined}
                    title={sidebarCollapsed ? item.label : undefined}
                    onClick={() => handleNavClick(item.key)}
                  >
                    <span className="acct-nav-icon">{item.icon}</span>
                    <span className="acct-nav-label" style={{ flex: 1, textAlign: "left" }}>{item.label}</span>
                    {item.liveDot && (
                      <span
                        className="acct-nav-livedot"
                        aria-label="Live stream connected"
                        style={{
                          width: 7,
                          height: 7,
                          borderRadius: "50%",
                          background: "var(--status-ok)",
                        }}
                      />
                    )}
                    {typeof item.badge === "number" && (
                      <span
                        className={`acct-nav-badge mono ${
                          item.badgeTone === "amber" ? "is-amber" : ""
                        }`}
                      >
                        {item.badge}
                      </span>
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
          aria-label={sidebarCollapsed ? "Cloud Home" : undefined}
          title={sidebarCollapsed ? "Cloud Home" : undefined}
          onClick={() => {
            setDrawerOpen(false);
            onGoHome();
          }}
        >
          <span className="acct-nav-icon">
            <Home size={16} strokeWidth={1.75} aria-hidden="true" />
          </span>
          <span className="acct-nav-label">Cloud Home</span>
        </button>
        <button
          type="button"
          className="acct-nav-item acct-signout-btn"
          aria-label={sidebarCollapsed ? "Sign out" : undefined}
          title={sidebarCollapsed ? "Sign out" : undefined}
          onClick={() => {
            setDrawerOpen(false);
            setConfirmSignOutOpen(true);
          }}
        >
          <span className="acct-nav-icon">
            <LogOut size={16} strokeWidth={1.75} aria-hidden="true" />
          </span>
          <span className="acct-nav-label">Sign out</span>
        </button>
      </div>
    </div>
  );

  return (
    <div
      className="acct-shell orbit-glass-shell"
      data-sidebar-collapsed={sidebarCollapsed ? "true" : "false"}
    >
      <div className="orbit-glass-backdrop" aria-hidden="true">
        <span className="orbit-glass-orb orbit-glass-orb--emerald" />
        <span className="orbit-glass-orb orbit-glass-orb--bronze" />
        <span className="orbit-glass-orb orbit-glass-orb--crimson" />
        <span className="orbit-glass-grain" />
      </div>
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
              <circle cx="12" cy="12" r="9.5" stroke="var(--ink-primary)" strokeWidth="1.5" />
              <circle cx="12" cy="12" r="5.2" stroke="var(--accent-brand)" strokeWidth="1.5" />
              <circle cx="12" cy="12" r="1.8" fill="var(--ink-primary)" />
            </svg>
            <span className="acct-brand-wordmark">ORBIT</span>
          </button>

          <span className="acct-topbar-divider" aria-hidden="true" />

          <span className="acct-breadcrumb" style={{ fontSize: "13px", color: "var(--ink-secondary)", letterSpacing: "0" }}>
            <span style={{ color: "var(--ink-muted)" }}>Workspace / </span>
            <span style={{ color: "var(--ink-primary)", fontWeight: 500 }}>{NAV_BREADCRUMBS[activeNav]}</span>
          </span>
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
                color: "var(--accent-brand)",
              }}
            >
              STAGING
            </span>
          ) : null}
        </div>

        <nav className="acct-topbar-nav acct-top-links" aria-label="Primary site navigation">
          <a href="/">Platform</a>
          <a href="/app/docs">Docs</a>
          <a href="/pricing/">Pricing</a>
          <a href="/app/use-cases">Use Cases</a>
          <a href="/blogs/">Resources</a>
        </nav>

        <div className="acct-topbar-right">
          <button
            ref={searchTriggerRef}
            type="button"
            className="acct-search-btn"
            aria-label="Search features and workspace"
            onClick={() => setSearchOpen(true)}
          >
            <Search size={13.5} aria-hidden="true" />
            <span className="acct-search-label">Search…</span>
            <kbd className="acct-kbd">⌘K</kbd>
          </button>
          <ThemeToggle />
          {typeof advancedMode === "boolean" && onToggleAdvancedMode && (
            <button
              type="button"
              role="switch"
              aria-checked={advancedMode}
              onClick={onToggleAdvancedMode}
              className="acct-mode-pill"
              style={{ fontSize: "12px" }}
            >
              {advancedMode ? "Advanced" : "Simple"}
            </button>
          )}
          {balanceLabel && (
            <button
              type="button"
              className="acct-balance-pill mono"
              onClick={() => handleNavClick("credits")}
              title="Open Billing"
            >
              {balanceLabel}
            </button>
          )}

          <div ref={avatarMenuRef} style={{ position: "relative" }}>
            <button
              type="button"
              className="acct-avatar-btn"
              aria-label="Account menu"
              aria-haspopup="menu"
              aria-expanded={avatarMenuOpen}
              title={[fullName, email].filter(Boolean).join(" · ") || "Account"}
              onClick={() => setAvatarMenuOpen((v) => !v)}
            >
              {avatarUrl ? (
                <img src={avatarUrl} alt="" className="acct-avatar-img" />
              ) : (
                <span>{initials}</span>
              )}
            </button>
            {avatarMenuOpen && (
              <div role="menu" className="acct-avatar-menu">
                <div className="acct-avatar-menu-meta">
                  <div style={{ fontSize: "13px", fontWeight: 600, color: "var(--ink-primary)" }}>
                    {fullName || "ORBIT User"}
                  </div>
                  <div style={{ fontSize: "11.5px", color: "var(--ink-muted)", overflow: "hidden", textOverflow: "ellipsis" }}>
                    {email}
                  </div>
                </div>
                <button
                  type="button"
                  role="menuitem"
                  className="acct-avatar-menu-item"
                  onClick={() => {
                    setAvatarMenuOpen(false);
                    handleNavClick("profile");
                  }}
                >
                  <User size={14} aria-hidden="true" /> Profile &amp; settings
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="acct-avatar-menu-item"
                  onClick={() => {
                    setAvatarMenuOpen(false);
                    onGoHome();
                  }}
                >
                  <Home size={14} aria-hidden="true" /> Cloud home
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="acct-avatar-menu-item"
                  style={{ color: "var(--status-danger)" }}
                  onClick={() => {
                    setAvatarMenuOpen(false);
                    setConfirmSignOutOpen(true);
                  }}
                >
                  <LogOut size={14} aria-hidden="true" /> Sign out
                </button>
              </div>
            )}
          </div>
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
                  <AlertTriangle size={15} color="var(--accent-brand)" aria-hidden="true" />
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
            {subTabs && (
              <div className="acct-subtabs" role="tablist" aria-label="Profile sections">
                {subTabs.map((tab) => {
                  const isTabActive = activeNav === tab.key;
                  return (
                    <button
                      key={tab.key}
                      type="button"
                      role="tab"
                      aria-selected={isTabActive}
                      className={`acct-subtab-btn ${isTabActive ? "is-active" : ""}`}
                      onClick={() => handleNavClick(tab.key)}
                    >
                      {tab.label}
                    </button>
                  );
                })}
              </div>
            )}
            <SectionErrorBoundary resetKey={activeNav}>
            <div key={activeNav} className="acct-section-enter">
              {children}
            </div>
          </SectionErrorBoundary>
          </div>
          <OrbitB2BFooter />
        </main>
      </div>

      <CommandSearchModal
        open={searchOpen}
        onClose={() => {
          setSearchOpen(false);
          searchTriggerRef.current?.focus();
        }}
        onNavigate={handleNavClick}
        onToggleAdvancedMode={onToggleAdvancedMode}
        workspaceItems={searchWorkspaceItems}
      />

      <ConfirmActionModal
        open={confirmSignOutOpen}
        title="Sign out of ORBIT?"
        impacts={[
          "You'll be signed out of this workspace on this browser.",
        ]}
        safeNote="Active API keys and running agents will continue unaffected."
        confirmLabel="Sign out"
        cancelLabel="Stay signed in"
        onCancel={() => setConfirmSignOutOpen(false)}
        onConfirm={() => {
          setConfirmSignOutOpen(false);
          onSignOut();
        }}
      />
    </div>
  );
}
