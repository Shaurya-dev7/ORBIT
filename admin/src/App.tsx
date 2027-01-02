import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  Building2,
  Command,
  CreditCard,
  LayoutDashboard,
  Lock,
  LogOut,
  ShieldAlert,
  ShieldCheck,
  Users,
} from "lucide-react";
import { AdminApiClient } from "./lib/api";
import { isLoopbackHostname } from "./lib/format";
import type {
  AdminAuditVerifyResponse,
  AdminBreakGlassResponse,
  AdminSession,
  PlatformKillSwitchesDto,
  ViewId,
} from "./lib/types";
import {
  ConfirmActionModal,
  type PendingConfirmAction,
} from "./components/ConfirmActionModal";
import { CommandPalette } from "./components/CommandPalette";
import { OverviewView } from "./views/OverviewView";
import { TenantsView } from "./views/TenantsView";
import { FleetProvidersView } from "./views/FleetProvidersView";
import { BillingView } from "./views/BillingView";
import { EnterpriseView } from "./views/EnterpriseView";
import { SecurityAuditView } from "./views/SecurityAuditView";

const NAV_ITEMS: Array<{ id: ViewId; label: string; icon: React.ReactNode }> = [
  { id: "overview", label: "Overview & Vitals", icon: <LayoutDashboard size={15} /> },
  { id: "tenants", label: "Tenants & Break-Glass", icon: <Users size={15} /> },
  { id: "fleet", label: "Fleet & Providers", icon: <Activity size={15} /> },
  { id: "billing", label: "Treasury & Replay", icon: <CreditCard size={15} /> },
  { id: "enterprise", label: "Enterprise & Licenses", icon: <Building2 size={15} /> },
  { id: "security", label: "Security & Audit", icon: <ShieldCheck size={15} /> },
];

export default function App() {
  const neonAuthUrl = import.meta.env.VITE_NEON_AUTH_URL as string | undefined;
  const allowDevLoopbackForm =
    typeof window !== "undefined" && isLoopbackHostname(window.location.hostname);
  // Keep bearer JWT strictly in memory (never persist in localStorage).
  const [jwtToken, setJwtToken] = useState<string>("");
  const jwtRef = useRef<string>("");
  const [devEmail, setDevEmail] = useState<string>(() =>
    allowDevLoopbackForm ? (localStorage.getItem("orbit_admin_dev_email") ?? "") : "",
  );
  const [devInput, setDevInput] = useState("");
  const [session, setSession] = useState<AdminSession | null>(null);
  const [authError, setAuthError] = useState<string | null>(null);
  const [authChecked, setAuthChecked] = useState<boolean>(!neonAuthUrl);

  const [view, setView] = useState<ViewId>("overview");
  const [lookupTenantId, setLookupTenantId] = useState<string | null>(null);
  const [confirmAction, setConfirmAction] = useState<PendingConfirmAction | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);

  const [auditVerify, setAuditVerify] = useState<AdminAuditVerifyResponse | null>(null);
  const [killSwitches, setKillSwitches] = useState<PlatformKillSwitchesDto | null>(null);

  // Break-Glass 15m audited read-only timer
  const [breakGlassTenantId, setBreakGlassTenantId] = useState<string | null>(null);
  const [breakGlassSecondsLeft, setBreakGlassSecondsLeft] = useState(0);
  const [breakGlassEndError, setBreakGlassEndError] = useState<string | null>(null);
  const [breakGlassFailedTenantId, setBreakGlassFailedTenantId] = useState<string | null>(null);
  const refreshInFlightRef = useRef<Promise<string | null> | null>(null);

  const refreshNeonJwt = useCallback(async (): Promise<string | null> => {
    if (!neonAuthUrl) return null;
    if (refreshInFlightRef.current) {
      return refreshInFlightRef.current;
    }
    const task = (async (): Promise<string | null> => {
      const base = neonAuthUrl.replace(/\/+$/, "");
      const params = new URLSearchParams(window.location.search);
      const verifier = params.get("neon_auth_session_verifier");
      const sessionUrl = verifier
        ? `${base}/get-session?neon_auth_session_verifier=${encodeURIComponent(verifier)}`
        : `${base}/get-session`;
      try {
        const res = await fetch(sessionUrl, {
          credentials: "include",
          signal: AbortSignal.timeout(10_000),
        });
        if (!res.ok) {
          jwtRef.current = "";
          setJwtToken("");
          setSession(null);
          return null;
        }
        let tok = res.headers.get("set-auth-jwt") ?? "";
        if (!tok) {
          const tokRes = await fetch(`${base}/token`, {
            credentials: "include",
            signal: AbortSignal.timeout(10_000),
          });
          if (tokRes.ok) {
            const d = (await tokRes.json().catch(() => ({}))) as {
              token?: string;
              jwt?: string;
            };
            tok = d.token ?? d.jwt ?? "";
          }
        }
        if (tok) {
          jwtRef.current = tok;
          setJwtToken(tok);
          if (verifier) {
            params.delete("neon_auth_session_verifier");
            const qs = params.toString();
            window.history.replaceState(
              null,
              "",
              `${window.location.pathname}${qs ? `?${qs}` : ""}`,
            );
          }
          return tok;
        }
      } catch {
        // Ignore silent probe failures when signed out or timed out
      }
      jwtRef.current = "";
      setJwtToken("");
      setSession(null);
      return null;
    })();
    refreshInFlightRef.current = task;
    try {
      return await task;
    } finally {
      if (refreshInFlightRef.current === task) {
        refreshInFlightRef.current = null;
      }
    }
  }, [neonAuthUrl]);

  const api = useMemo(
    () =>
      new AdminApiClient({
        jwtToken: jwtToken || undefined,
        devEmail: devEmail || undefined,
        breakGlassReadonly: breakGlassTenantId !== null,
        onUnauthorizedRefresh: neonAuthUrl ? refreshNeonJwt : undefined,
      }),
    [jwtToken, devEmail, breakGlassTenantId, neonAuthUrl, refreshNeonJwt],
  );

  const loadSession = useCallback(async () => {
    if (!jwtToken && !devEmail) return;
    setAuthError(null);
    try {
      const s = await api.get<AdminSession>("/api/admin/session");
      setSession(s);
    } catch (e) {
      setSession(null);
      setAuthError(e instanceof Error ? e.message : "Authentication failed");
      return;
    }
    try {
      const [ver, ks] = await Promise.all([
        api.get<AdminAuditVerifyResponse>("/api/admin/audit-log/verify"),
        api.get<PlatformKillSwitchesDto>("/api/admin/kill-switches"),
      ]);
      setAuditVerify(ver);
      setKillSwitches(ks);
    } catch (e) {
      setAuthError(e instanceof Error ? e.message : "Failed to load secondary admin state");
    }
  }, [api, jwtToken, devEmail]);

  useEffect(() => {
    if (!neonAuthUrl) return;
    // Purge any legacy localStorage JWT persisted by pre-Pass-2 builds.
    try {
      localStorage.removeItem("orbit_admin_jwt");
    } catch {
      // Ignore storage access restrictions
    }
    let cancelled = false;
    void refreshNeonJwt().finally(() => {
      if (!cancelled) setAuthChecked(true);
    });
    return () => {
      cancelled = true;
    };
  }, [neonAuthUrl, refreshNeonJwt]);

  useEffect(() => {
    void loadSession();
  }, [loadSession]);

  const exitBreakGlass = useCallback(
    async (tid: string) => {
      setBreakGlassTenantId(null);
      setBreakGlassSecondsLeft(0);
      try {
        await api.post<AdminBreakGlassResponse>(
          `/api/admin/tenants/${encodeURIComponent(tid)}/break-glass`,
          { action: "end" },
          "Break-glass session ended",
        );
        setBreakGlassEndError(null);
        setBreakGlassFailedTenantId(null);
      } catch (e) {
        setBreakGlassFailedTenantId(tid);
        setBreakGlassEndError(
          e instanceof Error
            ? `Failed to record break-glass end for ${tid}: ${e.message}`
            : `Failed to record break-glass end for ${tid}.`,
        );
      }
    },
    [api],
  );

  const requestStartBreakGlass = useCallback(
    (tid: string) => {
      setConfirmAction({
        title: `Start Read-Only Break-Glass (${tid})`,
        description:
          "Enters a 15-minute audited read-only impersonation session. All mutating admin calls will be blocked server-side by the Worker BFF until exited.",
        submitLabel: "Start 15m Read-Only Session",
        onConfirm: async (reason) => {
          await api.post<AdminBreakGlassResponse>(
            `/api/admin/tenants/${encodeURIComponent(tid)}/break-glass`,
            { action: "start", ttl_minutes: 15 },
            reason,
          );
          setBreakGlassTenantId(tid);
          setBreakGlassSecondsLeft(15 * 60);
        },
      });
    },
    [api],
  );

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPaletteOpen((v) => !v);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  useEffect(() => {
    if (!breakGlassTenantId) return;
    const activeTid = breakGlassTenantId;
    const id = window.setInterval(() => {
      setBreakGlassSecondsLeft((prev) => {
        if (prev <= 1) {
          void exitBreakGlass(activeTid);
          return 0;
        }
        return prev - 1;
      });
    }, 1000);
    return () => window.clearInterval(id);
  }, [breakGlassTenantId, exitBreakGlass]);

  const handleDevSignIn = (e: React.FormEvent) => {
    e.preventDefault();
    if (!allowDevLoopbackForm) return;
    const cleaned = devInput.trim().toLowerCase();
    if (!cleaned) return;
    localStorage.setItem("orbit_admin_dev_email", cleaned);
    setDevEmail(cleaned);
  };

  const handleSignOut = () => {
    try {
      localStorage.removeItem("orbit_admin_dev_email");
      localStorage.removeItem("orbit_admin_jwt");
    } catch {
      // Ignore storage access restrictions
    }
    jwtRef.current = "";
    setDevEmail("");
    setJwtToken("");
    setSession(null);
    setBreakGlassTenantId(null);
    setBreakGlassSecondsLeft(0);
  };

  const signInHref = neonAuthUrl
    ? `${neonAuthUrl.replace(/\/+$/, "")}/sign-in?callbackURL=${encodeURIComponent(
        typeof window !== "undefined" ? window.location.href : "",
      )}`
    : null;

  if (!session) {
    return (
      <div style={{ minHeight: "100vh", display: "grid", placeItems: "center", padding: 24 }}>
        <div className="card" style={{ width: "100%", maxWidth: 440, display: "grid", gap: 14 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Lock size={17} color="#6366f1" />
            <h1 style={{ margin: 0, fontSize: 17, fontWeight: 600 }}>
              ORBIT Mission Control
            </h1>
          </div>
          <p style={{ margin: 0, fontSize: 12, color: "var(--text-secondary)" }}>
            Isolated Double-Lock Super-Admin Console (Neon Auth JWT + Cloudflare Access Zero Trust).
          </p>
          {authError ? (
            <div className="badge badge-danger" style={{ borderRadius: 6, padding: 8 }}>
              {authError}
            </div>
          ) : null}
          {!authChecked ? (
            <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
              Checking Neon Auth session…
            </div>
          ) : null}
          {signInHref ? (
            <a
              href={signInHref}
              className="btn btn-primary"
              style={{ justifyContent: "center", textDecoration: "none" }}
            >
              Sign In with Neon Managed Auth
            </a>
          ) : null}
          {allowDevLoopbackForm ? (
            <form onSubmit={handleDevSignIn} style={{ display: "grid", gap: 8 }}>
              <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                Local Loopback Dev Sign-In (requires ADMIN_DEV_AUTH_BYPASS=1)
              </label>
              <input
                className="input"
                type="email"
                placeholder="founder@orbit.local"
                value={devInput}
                onChange={(e) => setDevInput(e.target.value)}
              />
              <button className="btn" type="submit" style={{ justifyContent: "center" }}>
                Enter Mission Control
              </button>
            </form>
          ) : !signInHref ? (
            <div className="badge badge-warn" style={{ borderRadius: 6, padding: 8 }}>
              Neon Auth URL is not configured for this origin.
            </div>
          ) : null}
        </div>
      </div>
    );
  }

  return (
    <div
      className="admin-shell"
      style={{
        minHeight: "100vh",
        display: "grid",
        gridTemplateColumns: "235px 1fr",
      }}
    >
      <aside
        className="admin-sidebar"
        style={{
          position: "sticky",
          top: 0,
          height: "100vh",
          borderRight: "1px solid var(--border-hairline)",
          background: "#0e1119",
          padding: 14,
          display: "flex",
          flexDirection: "column",
          justifyContent: "space-between",
        }}
      >
        <div style={{ display: "grid", gap: 12 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8, padding: "4px 6px" }}>
            <Lock size={15} color="#6366f1" />
            <strong style={{ fontSize: 13 }}>ORBIT God Mode</strong>
          </div>
          <nav style={{ display: "grid", gap: 4 }}>
            {NAV_ITEMS.map((item) => (
              <button
                key={item.id}
                className={`btn ${view === item.id ? "btn-primary" : ""}`}
                style={{ justifyContent: "flex-start", width: "100%" }}
                onClick={() => setView(item.id)}
              >
                {item.icon}
                {item.label}
              </button>
            ))}
          </nav>
        </div>

        <div style={{ display: "grid", gap: 8 }}>
          <button
            className="btn"
            style={{ justifyContent: "space-between", width: "100%" }}
            onClick={() => setPaletteOpen(true)}
          >
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <Command size={13} /> Palette
            </span>
            <span className="mono" style={{ fontSize: 10, color: "var(--text-muted)" }}>
              Ctrl+K
            </span>
          </button>
          <button
            className="btn"
            style={{ justifyContent: "flex-start", width: "100%" }}
            onClick={handleSignOut}
          >
            <LogOut size={13} /> Sign Out
          </button>
        </div>
      </aside>

      <div style={{ display: "flex", flexDirection: "column", minWidth: 0 }}>
        <header
          style={{
            borderBottom: "1px solid var(--border-hairline)",
            padding: "10px 20px",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 8,
            background: "#0d1018",
          }}
        >
          <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
            <span className="badge mono">{session.actor_email}</span>
            <span className={`badge ${session.cf_access_verified ? "badge-ok" : "badge-warn"}`}>
              {session.cf_access_verified ? "Neon JWT + CF Access" : session.auth_mode}
            </span>
            {auditVerify ? (
              <span className={`badge ${auditVerify.verified ? "badge-ok" : "badge-danger"}`}>
                Audit Chain: {auditVerify.verified ? "Verified" : "BROKEN"}
              </span>
            ) : null}
          </div>

          {killSwitches?.global_drain_mode ? (
            <span className="badge badge-danger">
              <ShieldAlert size={11} /> Global Drain Active
            </span>
          ) : null}
        </header>

        {breakGlassEndError && !breakGlassTenantId ? (
          <div
            role="alert"
            style={{
              background: "rgba(244, 63, 94, 0.14)",
              borderBottom: "1px solid rgba(244, 63, 94, 0.45)",
              padding: "8px 20px",
              fontSize: 12,
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              gap: 12,
            }}
          >
            <span>{breakGlassEndError}</span>
            <div style={{ display: "flex", gap: 6 }}>
              {breakGlassFailedTenantId ? (
                <button
                  className="btn btn-danger"
                  style={{ padding: "3px 8px" }}
                  onClick={() => void exitBreakGlass(breakGlassFailedTenantId)}
                >
                  Retry Audit End
                </button>
              ) : null}
              <button
                className="btn"
                style={{ padding: "3px 8px" }}
                onClick={() => {
                  setBreakGlassEndError(null);
                  setBreakGlassFailedTenantId(null);
                }}
              >
                Dismiss
              </button>
            </div>
          </div>
        ) : null}

        {breakGlassTenantId ? (
          <div
            style={{
              background: "rgba(245, 158, 11, 0.14)",
              borderBottom: "1px solid rgba(245, 158, 11, 0.4)",
              padding: "8px 20px",
              fontSize: 12,
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
            }}
          >
            <span>
              <strong>IMPERSONATING (READ-ONLY):</strong>{" "}
              <span className="mono">{breakGlassTenantId}</span> —{" "}
              <span className="mono">
                {String(Math.floor(breakGlassSecondsLeft / 60)).padStart(2, "0")}:
                {String(breakGlassSecondsLeft % 60).padStart(2, "0")}
              </span>
            </span>
            <button
              className="btn"
              style={{ padding: "3px 8px" }}
              onClick={() => void exitBreakGlass(breakGlassTenantId)}
            >
              Exit
            </button>
          </div>
        ) : null}

        <main style={{ padding: 20, maxWidth: 1320, width: "100%" }}>
          {view === "overview" ? (
            <OverviewView
              api={api}
              onConfirm={setConfirmAction}
              onKillSwitchesChanged={setKillSwitches}
            />
          ) : null}
          {view === "tenants" ? (
            <TenantsView
              api={api}
              initialTenantId={lookupTenantId}
              onConfirm={setConfirmAction}
              onEnterBreakGlass={requestStartBreakGlass}
              breakGlassTenantId={breakGlassTenantId}
              breakGlassSecondsLeft={breakGlassSecondsLeft}
              onExitBreakGlass={() => {
                if (breakGlassTenantId) void exitBreakGlass(breakGlassTenantId);
              }}
            />
          ) : null}
          {view === "fleet" ? (
            <FleetProvidersView api={api} onConfirm={setConfirmAction} />
          ) : null}
          {view === "billing" ? (
            <BillingView api={api} onConfirm={setConfirmAction} />
          ) : null}
          {view === "enterprise" ? (
            <EnterpriseView api={api} onConfirm={setConfirmAction} />
          ) : null}
          {view === "security" ? (
            <SecurityAuditView
              api={api}
              onConfirm={setConfirmAction}
              onAuditVerified={setAuditVerify}
            />
          ) : null}
        </main>
      </div>

      <ConfirmActionModal
        action={confirmAction}
        onClose={() => setConfirmAction(null)}
      />

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        onNavigate={setView}
        onVerifyAudit={() => {
          void api
            .get<AdminAuditVerifyResponse>("/api/admin/audit-log/verify")
            .then(setAuditVerify);
        }}
        onLookupTenant={(tid) => {
          setLookupTenantId(tid);
          setView("tenants");
        }}
      />
    </div>
  );
}
