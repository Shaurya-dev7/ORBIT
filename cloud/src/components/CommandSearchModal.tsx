import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  BarChart3,
  CornerDownLeft,
  Cpu,
  CreditCard,
  FolderKanban,
  KeyRound,
  Plug,
  Search,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Terminal,
  User,
  Users,
  Wallet,
  X,
} from "lucide-react";
import type { AccountNavKey } from "./AccountLayout";

export interface CommandSearchWorkspaceItem {
  id: string;
  label: string;
  sub?: string;
  kind: "project" | "provider-key" | "api-key";
  onSelect: () => void;
}

export interface CommandSearchModalProps {
  open: boolean;
  onClose: () => void;
  onNavigate: (key: AccountNavKey) => void;
  onToggleAdvancedMode?: () => void;
  workspaceItems?: CommandSearchWorkspaceItem[];
}

interface SearchEntry {
  id: string;
  group: "Navigate" | "Quick actions & features" | "Your workspace";
  label: string;
  subtitle?: string;
  keywords: string;
  icon: React.ReactNode;
  run: () => void;
}

export const CommandSearchModal: React.FC<CommandSearchModalProps> = ({
  open,
  onClose,
  onNavigate,
  onToggleAdvancedMode,
  workspaceItems = [],
}) => {
  const [query, setQuery] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const prevFocusRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!open) {
      setQuery("");
      setActiveIdx(0);
      if (prevFocusRef.current) {
        prevFocusRef.current.focus();
        prevFocusRef.current = null;
      }
      return;
    }
    prevFocusRef.current = document.activeElement as HTMLElement | null;
    const timer = window.setTimeout(() => inputRef.current?.focus(), 10);
    return () => window.clearTimeout(timer);
  }, [open]);

  const allEntries = useMemo<SearchEntry[]>(() => {
    const go = (key: AccountNavKey) => () => {
      onNavigate(key);
      onClose();
    };

    const navEntries: SearchEntry[] = [
      { id: "nav-dashboard", group: "Navigate", label: "Dashboard", subtitle: "Overview, spend, throughput & reliability", keywords: "overview home metrics charts spend kpi", icon: <BarChart3 size={15} />, run: go("dashboard") },
      { id: "nav-console", group: "Navigate", label: "Console", subtitle: "Workspace operations & routing", keywords: "ops run playground", icon: <Terminal size={15} />, run: go("console") },
      { id: "nav-runs", group: "Navigate", label: "Live runs", subtitle: "Active workflows, timelines & steering", keywords: "workflows trace events replay steer", icon: <Activity size={15} />, run: go("runs") },
      { id: "nav-approvals", group: "Navigate", label: "Approvals", subtitle: "OUTCOME_UNKNOWN side effects & plans", keywords: "hitl human approve pause", icon: <ShieldAlert size={15} />, run: go("approvals") },
      { id: "nav-projects", group: "Navigate", label: "Projects", subtitle: "Scoped projects, budgets & memory", keywords: "cap budget slug workspace folder", icon: <FolderKanban size={15} />, run: go("projects") },
      { id: "nav-api-keys", group: "Navigate", label: "API keys", subtitle: "Project-locked orb_proj_ keys", keywords: "token rotate revoke orb_proj", icon: <KeyRound size={15} />, run: go("api-keys") },
      { id: "nav-provider-keys", group: "Navigate", label: "Provider keys", subtitle: "BYOK vault (OpenAI, NVIDIA, OpenRouter…)", keywords: "byok vault openai anthropic nvidia gemini openrouter", icon: <Cpu size={15} />, run: go("provider-keys") },
      { id: "nav-mcp", group: "Navigate", label: "MCP connect", subtitle: "Cursor, Claude Desktop & VS Code setup", keywords: "mcp ide claude cursor vscode", icon: <Plug size={15} />, run: go("mcp") },
      { id: "nav-guardrails", group: "Navigate", label: "Guardrails", subtitle: "PII masking, spend caps & loop protection", keywords: "pii cap security policy loop redaction", icon: <ShieldCheck size={15} />, run: go("guardrails") },
      { id: "nav-credits", group: "Navigate", label: "Usage credits", subtitle: "Prepaid balance, top-ups & ledger", keywords: "balance recharge coins topup razorpay dodo wallet", icon: <Wallet size={15} />, run: go("credits") },
      { id: "nav-billing", group: "Navigate", label: "Plan & invoices", subtitle: "Subscription tier & tax receipts", keywords: "invoice gst billing plan receipt", icon: <CreditCard size={15} />, run: go("billing") },
      { id: "nav-members", group: "Navigate", label: "Members", subtitle: "Team access & invites", keywords: "team rbac roles invite org", icon: <Users size={15} />, run: go("members") },
      { id: "nav-profile", group: "Navigate", label: "Profile", subtitle: "Account identity & workspace name", keywords: "account name avatar", icon: <User size={15} />, run: go("profile") },
      { id: "nav-security", group: "Navigate", label: "Security", subtitle: "2FA & authentication controls", keywords: "2fa mfa password session", icon: <ShieldCheck size={15} />, run: go("security") },
      { id: "nav-notifications", group: "Navigate", label: "Notifications", subtitle: "Low-balance & incident alerts", keywords: "email alert webhook", icon: <Activity size={15} />, run: go("notifications") },
      { id: "nav-privacy", group: "Navigate", label: "Privacy & DPDP", subtitle: "Consent & data export controls", keywords: "dpdp gdpr consent delete export", icon: <ShieldAlert size={15} />, run: go("privacy") },
    ];

    const actionEntries: SearchEntry[] = [
      { id: "act-new-proj", group: "Quick actions & features", label: "New project", subtitle: "Create a project with daily cap & scoped key", keywords: "create project cap budget", icon: <Sparkles size={15} />, run: go("projects") },
      { id: "act-byok", group: "Quick actions & features", label: "Add BYOK provider key", subtitle: "Store an encrypted key in your vault", keywords: "byok vault add key openai nvidia openrouter", icon: <Cpu size={15} />, run: go("provider-keys") },
      { id: "act-mint", group: "Quick actions & features", label: "Mint project API key", subtitle: "Generate a project-locked orb_proj_ key", keywords: "mint create generate rotate api key", icon: <KeyRound size={15} />, run: go("api-keys") },
      { id: "act-env", group: "Quick actions & features", label: "Configure Local .env Pass-Through", subtitle: "Zero-storage RAM-only X-Orbit-Provider-Key", keywords: "env local passthrough ephemeral header zero storage", icon: <Terminal size={15} />, run: go("projects") },
      { id: "act-recharge", group: "Quick actions & features", label: "Recharge credits", subtitle: "Instant INR (UPI/Razorpay) or USD (Dodo)", keywords: "recharge topup buy credits coins wallet", icon: <Wallet size={15} />, run: go("credits") },
      { id: "act-pii", group: "Quick actions & features", label: "Configure PII & spend guardrails", subtitle: "Set PII masking and hard-stop limits", keywords: "pii cap guardrail redact block", icon: <ShieldCheck size={15} />, run: go("guardrails") },
      { id: "act-mcp", group: "Quick actions & features", label: "Open MCP connect setup", subtitle: "Copy IDE configuration JSON", keywords: "mcp cursor claude vscode setup", icon: <Plug size={15} />, run: go("mcp") },
      { id: "act-invoices", group: "Quick actions & features", label: "View invoices", subtitle: "Download GST / VAT receipts", keywords: "invoice receipt tax billing", icon: <CreditCard size={15} />, run: go("billing") },
      ...(onToggleAdvancedMode
        ? [
            {
              id: "act-mode",
              group: "Quick actions & features" as const,
              label: "Toggle Simple / Advanced mode",
              subtitle: "Switch console density & power controls",
              keywords: "simple advanced toggle mode density",
              icon: <Sparkles size={15} />,
              run: () => {
                onToggleAdvancedMode();
                onClose();
              },
            },
          ]
        : []),
    ];

    const wsEntries: SearchEntry[] = workspaceItems.map((it) => ({
      id: `ws-${it.kind}-${it.id}`,
      group: "Your workspace",
      label: it.label,
      subtitle: it.sub,
      keywords: `${it.label} ${it.sub ?? ""} ${it.kind}`,
      icon:
        it.kind === "project" ? (
          <FolderKanban size={15} />
        ) : it.kind === "provider-key" ? (
          <Cpu size={15} />
        ) : (
          <KeyRound size={15} />
        ),
      run: () => {
        it.onSelect();
        onClose();
      },
    }));

    return [...navEntries, ...actionEntries, ...wsEntries];
  }, [onClose, onNavigate, onToggleAdvancedMode, workspaceItems]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return allEntries;
    const terms = q.split(/\s+/).filter(Boolean);
    return allEntries.filter((entry) => {
      const hay = `${entry.label} ${entry.subtitle ?? ""} ${entry.keywords}`.toLowerCase();
      return terms.every((t) => hay.includes(t));
    });
  }, [allEntries, query]);

  useEffect(() => {
    setActiveIdx(0);
  }, [query]);

  if (!open) return null;

  const grouped = new Map<SearchEntry["group"], Array<{ entry: SearchEntry; flatIdx: number }>>();
  filtered.forEach((entry, flatIdx) => {
    const list = grouped.get(entry.group) ?? [];
    list.push({ entry, flatIdx });
    grouped.set(entry.group, list);
  });

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setActiveIdx((i) => (filtered.length ? (i + 1) % filtered.length : 0));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActiveIdx((i) => (filtered.length ? (i - 1 + filtered.length) % filtered.length : 0));
    } else if (e.key === "Enter" && filtered[activeIdx]) {
      e.preventDefault();
      filtered[activeIdx].run();
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Search features and workspace"
      onClick={onClose}
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 120,
        background: "rgba(4, 6, 10, 0.74)",
        backdropFilter: "blur(4px)",
        display: "flex",
        alignItems: "flex-start",
        justifyContent: "center",
        padding: "min(14vh, 110px) 16px 24px",
      }}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        onKeyDown={handleKeyDown}
        style={{
          width: "100%",
          maxWidth: 560,
          background: "var(--bg-surface)",
          border: "1px solid var(--border-hairline)",
          borderRadius: 12,
          boxShadow: "0 24px 64px rgba(0, 0, 0, 0.6)",
          overflow: "hidden",
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 10,
            padding: "12px 14px",
            borderBottom: "1px solid var(--border-hairline)",
          }}
        >
          <Search size={16} color="var(--ink-muted)" aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search features, pages, projects, or keys…"
            aria-label="Search features, pages, projects, or keys"
            autoComplete="off"
            style={{
              flex: 1,
              background: "transparent",
              border: 0,
              outline: "none",
              color: "var(--ink-primary)",
              fontSize: 14,
            }}
          />
          <button
            type="button"
            aria-label="Close search"
            onClick={onClose}
            style={{
              border: 0,
              background: "transparent",
              color: "var(--ink-muted)",
              cursor: "pointer",
              padding: 4,
              display: "grid",
              placeItems: "center",
            }}
          >
            <X size={15} />
          </button>
        </div>

        <div style={{ maxHeight: 380, overflowY: "auto", padding: "6px" }}>
          {filtered.length === 0 ? (
            <div style={{ padding: "28px 16px", textAlign: "center", color: "var(--ink-muted)", fontSize: 13 }}>
              No matching features or workspace items for &ldquo;{query}&rdquo;.
            </div>
          ) : (
            Array.from(grouped.entries()).map(([group, rows]) => (
              <div key={group} style={{ marginBottom: 6 }}>
                <div
                  style={{
                    fontSize: 11,
                    fontWeight: 500,
                    color: "var(--ink-muted)",
                    padding: "6px 10px 4px",
                  }}
                >
                  {group}
                </div>
                {rows.map(({ entry, flatIdx }) => {
                  const isActive = flatIdx === activeIdx;
                  return (
                    <button
                      key={entry.id}
                      type="button"
                      onMouseEnter={() => setActiveIdx(flatIdx)}
                      onClick={entry.run}
                      style={{
                        width: "100%",
                        display: "flex",
                        alignItems: "center",
                        gap: 10,
                        padding: "8px 10px",
                        borderRadius: 7,
                        border: 0,
                        background: isActive ? "rgba(229, 169, 92, 0.14)" : "transparent",
                        color: isActive ? "var(--ink-primary)" : "#c9d0dc",
                        cursor: "pointer",
                        textAlign: "left",
                      }}
                    >
                      <span style={{ color: isActive ? "var(--accent-brand)" : "var(--ink-muted)", display: "inline-flex" }}>
                        {entry.icon}
                      </span>
                      <span style={{ flex: 1, minWidth: 0 }}>
                        <span style={{ display: "block", fontSize: 13, fontWeight: 500 }}>
                          {entry.label}
                        </span>
                        {entry.subtitle && (
                          <span
                            style={{
                              display: "block",
                              fontSize: 11.5,
                              color: "var(--ink-muted)",
                              whiteSpace: "nowrap",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                            }}
                          >
                            {entry.subtitle}
                          </span>
                        )}
                      </span>
                      {isActive && (
                        <CornerDownLeft size={13} color="var(--accent-brand)" aria-hidden="true" />
                      )}
                    </button>
                  );
                })}
              </div>
            ))
          )}
        </div>

        <div
          className="mono"
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            padding: "8px 12px",
            borderTop: "1px solid var(--border-hairline)",
            fontSize: 11,
            color: "var(--ink-muted)",
          }}
        >
          <span>↑↓ navigate · Enter open · Esc close</span>
          <span>Features &amp; workspace only</span>
        </div>
      </div>
    </div>
  );
};
