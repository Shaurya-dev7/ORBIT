import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Building2,
  Command,
  Contrast,
  CreditCard,
  Eye,
  EyeOff,
  Globe,
  LayoutDashboard,
  Lock,
  LogOut,
  Menu,
  MessageSquareWarning,
  Moon,
  Palette,
  PanelLeftClose,
  PanelLeftOpen,
  Search,
  ShieldAlert,
  ShieldCheck,
  Sun,
  TicketPercent,
  UserCheck,
  Users,
  X,
} from "lucide-react";
import { AdminApiClient } from "./lib/api";
import { formatServerEnvBadge, isLoopbackHostname } from "./lib/format";
import {
  exchangeSessionVerifier,
  fetchAdminSessionJwt,
  readOAuthCallbackState,
  signInWithEmail,
  signOutAdmin,
  startSocialSignIn,
} from "./lib/neonAuth";
import type {
  AdminAuditVerifyResponse,
  AdminBreakGlassResponse,
  AdminSession,
  AdminSystemVitalsResponse,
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
import { MembersView } from "./views/MembersView";
import { WebsiteView } from "./views/WebsiteView";
import { FleetProvidersView } from "./views/FleetProvidersView";
import { TelemetryView } from "./views/TelemetryView";
import { SupportView } from "./views/SupportView";
import { CouponsView } from "./views/CouponsView";
import { BillingView } from "./views/BillingView";
import { EnterpriseView } from "./views/EnterpriseView";
import { SecurityAuditView } from "./views/SecurityAuditView";

const NAV_GROUPS: Array<{
  group: string;
  items: Array<{ id: ViewId; label: string; icon: React.ReactNode }>;
}> = [
  {
    group: "Operate",
    items: [
      { id: "overview", label: "Overview & Vitals", icon: <LayoutDashboard size={15} /> },
      { id: "fleet", label: "Fleet & Providers", icon: <Activity size={15} /> },
      { id: "telemetry", label: "Errors & Rate Limits", icon: <AlertTriangle size={15} /> },
    ],
  },
  {
    group: "Customers & Growth",
    items: [
      { id: "support", label: "Support & Feedback", icon: <MessageSquareWarning size={15} /> },
      { id: "tenants", label: "Tenants & Break-Glass", icon: <Users size={15} /> },
      { id: "members", label: "Members & Users", icon: <UserCheck size={15} /> },
      { id: "coupons", label: "Coupons & Growth", icon: <TicketPercent size={15} /> },
    ],
  },
  {
    group: "Website & Content",
    items: [
      { id: "website", label: "Website & Live CMS", icon: <Globe size={15} /> },
    ],
  },
  {
    group: "Platform & Security",
    items: [
      { id: "billing", label: "Treasury & Replay", icon: <CreditCard size={15} /> },
      { id: "enterprise", label: "Enterprise & Licenses", icon: <Building2 size={15} /> },
      { id: "security", label: "Security, IP & Audit", icon: <ShieldCheck size={15} /> },
    ],
  },
];

const NAV_ITEMS = NAV_GROUPS.flatMap((g) => g.items);

function formatLoginError(raw: string): {
  message: string;
  isForbiddenEmail: boolean;
} {
  if (raw.includes("ADMIN_EMAIL_FORBIDDEN")) {
    return {
      message:
        "Access denied (403 ADMIN_EMAIL_FORBIDDEN): Your signed-in email is not in ADMIN_EMAILS for ORBIT Mission Control. Sign out and use an allowlisted admin account.",
      isForbiddenEmail: true,
    };
  }
  if (raw.includes("ADMIN_ALLOWLIST_UNCONFIGURED")) {
    return {
      message:
        "ADMIN_ALLOWLIST_UNCONFIGURED: Set ADMIN_EMAILS in admin/.dev.vars (or Worker secrets) before signing in.",
      isForbiddenEmail: false,
    };
  }
  if (
    raw.includes("ADMIN_BFF_UNREACHABLE") ||
    raw.includes("BAD_GATEWAY") ||
    raw.includes("Failed to fetch") ||
    raw.includes("NetworkError") ||
    /\(502\)/.test(raw)
  ) {
    return {
      message:
        "Admin Worker BFF is unreachable at http://127.0.0.1:8788. Start it with `npm --prefix admin run dev:worker` (and confirm `orbitd` is running on :8080).",
      isForbiddenEmail: false,
    };
  }
  if (raw.includes("NEON_AUTH_NOT_CONFIGURED")) {
    return {
      message:
        "Neon Auth is not configured (503). Verify VITE_NEON_AUTH_URL in admin/.env.local and NEON_AUTH_BASE_URL in admin/.dev.vars.",
      isForbiddenEmail: false,
    };
  }
  return { message: raw, isForbiddenEmail: false };
}

function GoogleMark() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
      <path
        fill="#EA4335"
        d="M12 10.2v3.9h5.5c-.2 1.3-1.5 3.9-5.5 3.9-3.3 0-6-2.7-6-6s2.7-6 6-6c1.9 0 3.1.8 3.9 1.5l2.6-2.5C16.8 3.4 14.6 2.5 12 2.5 6.8 2.5 2.5 6.8 2.5 12s4.3 9.5 9.5 9.5c5.5 0 9.1-3.9 9.1-9.3 0-.6-.1-1.1-.2-1.6H12z"
      />
    </svg>
  );
}

function GitHubMark() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
      <path d="M12 2C6.5 2 2 6.6 2 12.2c0 4.5 2.9 8.3 6.8 9.6.5.1.7-.2.7-.5v-1.8c-2.8.6-3.4-1.2-3.4-1.2-.4-1.2-1.1-1.5-1.1-1.5-.9-.6.1-.6.1-.6 1 .1 1.5 1.1 1.5 1.1.9 1.5 2.3 1.1 2.9.8.1-.7.3-1.1.6-1.4-2.2-.3-4.6-1.1-4.6-5.1 0-1.1.4-2 1-2.8-.1-.3-.4-1.3.1-2.7 0 0 .8-.3 2.8 1a9.4 9.4 0 0 1 5 0c1.9-1.3 2.8-1 2.8-1 .5 1.4.2 2.4.1 2.7.7.8 1 1.7 1 2.8 0 4-2.3 4.8-4.6 5.1.4.3.7 1 .7 2v2.9c0 .3.2.6.7.5 4-1.3 6.8-5.1 6.8-9.6C22 6.6 17.5 2 12 2z" />
    </svg>
  );
}

export default function App() {
  const allowDevLoopbackForm =
    typeof window !== "undefined" && isLoopbackHostname(window.location.hostname);
  // Keep bearer JWT strictly in memory (never persist in localStorage).
  const [jwtToken, setJwtToken] = useState<string>("");
  const jwtRef = useRef<string>("");
  const [devEmail, setDevEmail] = useState<string>(() =>
    allowDevLoopbackForm ? (localStorage.getItem("orbit_admin_dev_email") ?? "") : "",
  );
  const [devInput, setDevInput] = useState("");
  const [emailInput, setEmailInput] = useState("");
  const [passwordInput, setPasswordInput] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [authAction, setAuthAction] = useState<"idle" | "email" | "google" | "github">("idle");
  const [session, setSession] = useState<AdminSession | null>(null);
  const [authError, setAuthError] = useState<string | null>(null);
  const [authChecked, setAuthChecked] = useState<boolean>(false);

  const [view, setView] = useState<ViewId>("overview");
  const [lookupTenantId, setLookupTenantId] = useState<string | null>(null);
  const [fleetStatusFilter, setFleetStatusFilter] = useState<string>("");
  const [confirmAction, setConfirmAction] = useState<PendingConfirmAction | null>(null);
  const [signOutConfirmOpen, setSignOutConfirmOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [mobileNavOpen, setMobileNavOpen] = useState(false);

  // Glass Control Room presentation preferences (non-secret UI state)
  const [theme, setTheme] = useState<"dark" | "light">(() => {
    try {
      return localStorage.getItem("orbit_admin_theme") === "light" ? "light" : "dark";
    } catch {
      return "dark";
    }
  });
  const [tint, setTint] = useState<"ambient" | "minimal">(() => {
    try {
      return localStorage.getItem("orbit_admin_tint") === "minimal" ? "minimal" : "ambient";
    } catch {
      return "ambient";
    }
  });
  const [folded, setFolded] = useState<boolean>(() => {
    try {
      return localStorage.getItem("orbit_admin_folded") === "1";
    } catch {
      return false;
    }
  });

  const [auditVerify, setAuditVerify] = useState<AdminAuditVerifyResponse | null>(null);
  const [killSwitches, setKillSwitches] = useState<PlatformKillSwitchesDto | null>(null);
  const [vitals, setVitals] = useState<AdminSystemVitalsResponse | null>(null);
  const [sessionNonce, setSessionNonce] = useState(0);

  const toggleTheme = () => {
    const next = theme === "dark" ? "light" : "dark";
    setTheme(next);
    try {
      localStorage.setItem("orbit_admin_theme", next);
    } catch {
      // ignore
    }
  };
  const toggleTint = () => {
    const next = tint === "ambient" ? "minimal" : "ambient";
    setTint(next);
    try {
      localStorage.setItem("orbit_admin_tint", next);
    } catch {
      // ignore
    }
  };
  const toggleFolded = () => {
    const next = !folded;
    setFolded(next);
    try {
      localStorage.setItem("orbit_admin_folded", next ? "1" : "0");
    } catch {
      // ignore
    }
  };

  const navigate = useCallback((nextView: ViewId, opts?: { fleetStatus?: string }) => {
    if (nextView === "fleet" && opts?.fleetStatus !== undefined) {
      setFleetStatusFilter(opts.fleetStatus);
    }
    setView(nextView);
    setMobileNavOpen(false);
  }, []);

  // Break-Glass 15m audited read-only timer
  const [breakGlassTenantId, setBreakGlassTenantId] = useState<string | null>(null);
  const [breakGlassSecondsLeft, setBreakGlassSecondsLeft] = useState(0);
  const [breakGlassEndError, setBreakGlassEndError] = useState<string | null>(null);
  const [breakGlassFailedTenantId, setBreakGlassFailedTenantId] = useState<string | null>(null);
  const refreshInFlightRef = useRef<Promise<string | null> | null>(null);
  const devEmailRef = useRef<string>(devEmail);
  devEmailRef.current = devEmail;

  const refreshNeonJwt = useCallback(async (): Promise<string | null> => {
    if (refreshInFlightRef.current) {
      return refreshInFlightRef.current;
    }
    const task = (async (): Promise<string | null> => {
      const tok = await fetchAdminSessionJwt();
      if (tok) {
        // Update ref only so a persistent 401 from /api/admin/session never
        // retriggers loadSession in an infinite useEffect retry loop.
        jwtRef.current = tok;
        return tok;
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
  }, []);

  const api = useMemo(
    () =>
      new AdminApiClient({
        jwtToken: jwtToken || undefined,
        devEmail: devEmail || undefined,
        breakGlassReadonly: breakGlassTenantId !== null,
        onUnauthorizedRefresh: jwtToken ? refreshNeonJwt : undefined,
      }),
    [jwtToken, devEmail, breakGlassTenantId, refreshNeonJwt],
  );

  const loadSession = useCallback(async () => {
    if (!jwtRef.current && !devEmailRef.current) return;
    setAuthError(null);
    const client = new AdminApiClient({
      jwtToken: jwtRef.current || undefined,
      devEmail: devEmailRef.current || undefined,
      breakGlassReadonly: breakGlassTenantId !== null,
      onUnauthorizedRefresh: jwtRef.current ? refreshNeonJwt : undefined,
    });
    try {
      const s = await client.get<AdminSession>("/api/admin/session");
      setSession(s);
      if (jwtRef.current && jwtRef.current !== jwtToken) {
        setJwtToken(jwtRef.current);
      }
    } catch (e) {
      setSession(null);
      setAuthError(e instanceof Error ? e.message : "Authentication failed");
      return;
    }
    try {
      const [ver, ks, vt] = await Promise.all([
        client.get<AdminAuditVerifyResponse>("/api/admin/audit-log/verify"),
        client.get<PlatformKillSwitchesDto>("/api/admin/kill-switches"),
        client
          .get<AdminSystemVitalsResponse>("/api/admin/system/vitals")
          .catch(() => null),
      ]);
      setAuditVerify(ver);
      setKillSwitches(ks);
      if (vt) setVitals(vt);
    } catch (e) {
      setAuthError(e instanceof Error ? e.message : "Failed to load secondary admin state");
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [breakGlassTenantId, refreshNeonJwt]);

  useEffect(() => {
    // Purge any legacy localStorage JWT persisted by pre-Pass-2 builds.
    try {
      localStorage.removeItem("orbit_admin_jwt");
    } catch {
      // Ignore storage access restrictions
    }
    let cancelled = false;
    const bootstrap = async () => {
      const { verifier, oauthError } = readOAuthCallbackState();
      if (oauthError) {
        if (!cancelled) {
          setAuthError(`OAuth provider returned an error: ${oauthError}`);
          setAuthChecked(true);
        }
        return;
      }
      if (verifier) {
        const outcome = await exchangeSessionVerifier(verifier);
        if (cancelled) return;
        if (outcome.status === "authenticated" && outcome.result?.token) {
          try {
            localStorage.removeItem("orbit_admin_dev_email");
          } catch {
            // Ignore storage access restrictions
          }
          devEmailRef.current = "";
          setDevEmail("");
          jwtRef.current = outcome.result.token;
          setJwtToken(outcome.result.token);
          setSessionNonce((n) => n + 1);
        } else if (outcome.status === "diagnostic_error") {
          setAuthError(outcome.diagnosticMessage ?? "OAuth session exchange failed.");
        }
        setAuthChecked(true);
        return;
      }
      const tok = await refreshNeonJwt();
      if (cancelled) return;
      if (tok) {
        setJwtToken(tok);
        setSessionNonce((n) => n + 1);
      } else if (devEmailRef.current) {
        setSessionNonce((n) => n + 1);
      }
      setAuthChecked(true);
    };
    void bootstrap();
    return () => {
      cancelled = true;
    };
  }, [refreshNeonJwt]);

  useEffect(() => {
    if (!authChecked || sessionNonce === 0) return;
    void loadSession();
  }, [authChecked, sessionNonce, loadSession]);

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

  const handleEmailSignIn = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!emailInput.trim() || !passwordInput) return;
    setAuthError(null);
    setAuthAction("email");
    try {
      const res = await signInWithEmail(emailInput, passwordInput);
      try {
        localStorage.removeItem("orbit_admin_dev_email");
      } catch {
        // Ignore storage access restrictions
      }
      devEmailRef.current = "";
      setDevEmail("");
      setPasswordInput("");
      jwtRef.current = res.token;
      setJwtToken(res.token);
      setAuthChecked(true);
      setSessionNonce((n) => n + 1);
    } catch (err) {
      setAuthError(err instanceof Error ? err.message : "Email sign-in failed");
    } finally {
      setAuthAction("idle");
    }
  };

  const handleSocialSignIn = async (provider: "google" | "github") => {
    setAuthError(null);
    setAuthAction(provider);
    try {
      await startSocialSignIn(provider);
    } catch (err) {
      setAuthError(
        err instanceof Error ? err.message : `${provider} sign-in failed`,
      );
      setAuthAction("idle");
    }
  };

  const handleDevSignIn = (e: React.FormEvent) => {
    e.preventDefault();
    if (!allowDevLoopbackForm) return;
    const cleaned = devInput.trim().toLowerCase();
    if (!cleaned) return;
    setAuthError(null);
    jwtRef.current = "";
    setJwtToken("");
    localStorage.setItem("orbit_admin_dev_email", cleaned);
    devEmailRef.current = cleaned;
    setDevEmail(cleaned);
    setAuthChecked(true);
    setSessionNonce((n) => n + 1);
  };

  const handleSignOut = async () => {
    try {
      localStorage.removeItem("orbit_admin_dev_email");
      localStorage.removeItem("orbit_admin_jwt");
    } catch {
      // Ignore storage access restrictions
    }
    jwtRef.current = "";
    devEmailRef.current = "";
    setDevEmail("");
    setJwtToken("");
    setSession(null);
    setAuthError(null);
    setBreakGlassTenantId(null);
    setBreakGlassSecondsLeft(0);
    await signOutAdmin();
  };

  const formattedAuthError = authError ? formatLoginError(authError) : null;
  const authBusy = authAction !== "idle";
  const envBadge = formatServerEnvBadge(vitals?.storage_backend);
  const currentNav = NAV_ITEMS.find((n) => n.id === view) ?? NAV_ITEMS[0];

  if (!session) {
    return (
      <div className="crg-root crg-login-shell" data-theme={theme} data-tint={tint}>
        <div className="card" style={{ width: "100%", maxWidth: 440, display: "grid", gap: 16 }}>
          <div style={{ display: "grid", gap: 6 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Lock size={17} color="#6366f1" />
              <h1 style={{ margin: 0, fontSize: 17, fontWeight: 600 }}>
                ORBIT Mission Control
              </h1>
            </div>
            <p style={{ margin: 0, fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.5 }}>
              Isolated Double-Lock Super-Admin Console (Neon Auth JWT + Cloudflare Access Zero Trust).
            </p>
          </div>

          {formattedAuthError ? (
            <div
              role="alert"
              className="badge badge-danger"
              style={{
                borderRadius: 6,
                padding: 10,
                display: "grid",
                gap: 8,
                lineHeight: 1.45,
                whiteSpace: "normal",
              }}
            >
              <span>{formattedAuthError.message}</span>
              {formattedAuthError.isForbiddenEmail ? (
                <button
                  type="button"
                  className="btn"
                  style={{ justifySelf: "start", padding: "4px 10px" }}
                  onClick={() => void handleSignOut()}
                >
                  <LogOut size={12} /> Sign Out &amp; Switch Account
                </button>
              ) : null}
            </div>
          ) : null}

          {!authChecked ? (
            <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
              Checking Neon Auth session…
            </div>
          ) : null}

          <form onSubmit={(e) => void handleEmailSignIn(e)} style={{ display: "grid", gap: 10 }}>
            <div style={{ display: "grid", gap: 5 }}>
              <label
                htmlFor="admin-email"
                style={{ fontSize: 11, fontWeight: 500, color: "var(--text-secondary)" }}
              >
                Admin Email
              </label>
              <input
                id="admin-email"
                className="input"
                type="email"
                autoComplete="email"
                required
                placeholder="admin@orbit.dev"
                value={emailInput}
                onChange={(e) => setEmailInput(e.target.value)}
                disabled={authBusy}
              />
            </div>

            <div style={{ display: "grid", gap: 5 }}>
              <label
                htmlFor="admin-password"
                style={{ fontSize: 11, fontWeight: 500, color: "var(--text-secondary)" }}
              >
                Password
              </label>
              <div style={{ position: "relative", display: "flex", alignItems: "center" }}>
                <input
                  id="admin-password"
                  className="input"
                  type={showPassword ? "text" : "password"}
                  autoComplete="current-password"
                  required
                  placeholder="Enter password"
                  style={{ paddingRight: 34 }}
                  value={passwordInput}
                  onChange={(e) => setPasswordInput(e.target.value)}
                  disabled={authBusy}
                />
                <button
                  type="button"
                  aria-label={showPassword ? "Hide password" : "Show password"}
                  onClick={() => setShowPassword((v) => !v)}
                  style={{
                    position: "absolute",
                    right: 6,
                    background: "transparent",
                    border: "none",
                    color: "var(--text-secondary)",
                    cursor: "pointer",
                    display: "inline-flex",
                    padding: 4,
                  }}
                >
                  {showPassword ? <EyeOff size={14} /> : <Eye size={14} />}
                </button>
              </div>
            </div>

            <button
              className="btn btn-primary"
              type="submit"
              disabled={authBusy || !emailInput.trim() || !passwordInput}
              style={{ justifyContent: "center", padding: "9px 12px" }}
            >
              {authAction === "email" ? "Signing in…" : "Sign In with Email"}
            </button>
          </form>

          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: 10,
              fontSize: 11,
              color: "var(--text-muted)",
            }}
          >
            <span style={{ flex: 1, height: 1, background: "var(--border-hairline)" }} />
            <span>or continue with</span>
            <span style={{ flex: 1, height: 1, background: "var(--border-hairline)" }} />
          </div>

          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <button
              type="button"
              className="btn"
              disabled={authBusy}
              style={{ justifyContent: "center", padding: "8px 10px" }}
              onClick={() => void handleSocialSignIn("google")}
            >
              <GoogleMark />
              {authAction === "google" ? "Redirecting…" : "Continue with Google"}
            </button>
            <button
              type="button"
              className="btn"
              disabled={authBusy}
              style={{ justifyContent: "center", padding: "8px 10px" }}
              onClick={() => void handleSocialSignIn("github")}
            >
              <GitHubMark />
              {authAction === "github" ? "Redirecting…" : "Continue with GitHub"}
            </button>
          </div>

          {allowDevLoopbackForm ? (
            <details
              style={{
                borderTop: "1px solid var(--border-hairline)",
                paddingTop: 12,
              }}
            >
              <summary
                style={{
                  fontSize: 11,
                  color: "var(--text-muted)",
                  cursor: "pointer",
                  userSelect: "none",
                }}
              >
                Local Loopback Dev Sign-In (ADMIN_DEV_AUTH_BYPASS=1)
              </summary>
              <form
                onSubmit={handleDevSignIn}
                style={{ display: "grid", gap: 8, marginTop: 10 }}
              >
                <label
                  htmlFor="admin-dev-email"
                  style={{ fontSize: 11, color: "var(--text-secondary)" }}
                >
                  Allowlisted local email
                </label>
                <input
                  id="admin-dev-email"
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
            </details>
          ) : null}
        </div>
      </div>
    );
  }

  const tickTotal = 16;
  const cpuWarnTicks = vitals
    ? Math.max(0, Math.min(tickTotal, Math.round((vitals.cpu_usage_pct / 100) * tickTotal)))
    : 0;
  const memHigh = (vitals?.memory_usage_pct ?? 0) >= 85;

  return (
    <div className="crg-root" data-theme={theme} data-tint={tint}>
      <div className="admin-shell" data-folded={folded ? "1" : "0"}>
        <aside className="admin-sidebar" data-mobile-open={mobileNavOpen ? "1" : "0"}>
          <div style={{ display: "grid", gap: 10 }}>
            <div className="crg-brand" style={{ justifyContent: "space-between" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <div className="crg-brand__mark">
                  <Lock size={14} />
                </div>
                <strong className="crg-hide-folded" style={{ fontSize: 13.5, letterSpacing: "-0.01em" }}>
                  ORBIT
                </strong>
                <span className="crg-brand__tag crg-hide-folded">God Mode</span>
              </div>
              <button
                type="button"
                className="crg-icon-btn mobile-menu-btn"
                aria-label="Close navigation menu"
                onClick={() => setMobileNavOpen(false)}
              >
                <X size={14} />
              </button>
            </div>

            <nav className="crg-nav" aria-label="Mission Control navigation" style={{ display: "grid", gap: 10 }}>
              {NAV_GROUPS.map((grp) => (
                <div key={grp.group} style={{ display: "grid", gap: 2 }}>
                  <div className="crg-rail-label crg-hide-folded" style={{ marginTop: 2 }}>
                    {grp.group}
                  </div>
                  {grp.items.map((item) => (
                    <button
                      key={item.id}
                      type="button"
                      className="crg-nav-btn"
                      aria-current={view === item.id ? "page" : undefined}
                      title={item.label}
                      onClick={() => navigate(item.id)}
                    >
                      {item.icon}
                      <span className="crg-hide-folded">{item.label}</span>
                    </button>
                  ))}
                </div>
              ))}
            </nav>
          </div>

          <div style={{ display: "grid", gap: 8 }}>
            <div className="crg-system-mini crg-hide-folded">
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: 10.5, color: "var(--text-secondary)" }}>
                <span>Kernel Vitals</span>
                <span className="mono">
                  {vitals ? `${vitals.cpu_usage_pct.toFixed(0)}% CPU` : "syncing"}
                </span>
              </div>
              <div className="crg-system-ticks" aria-hidden="true">
                {Array.from({ length: tickTotal }).map((_, i) => (
                  <span
                    key={i}
                    data-down={memHigh && i >= tickTotal - 3 ? "1" : undefined}
                    data-warn={!memHigh && i < cpuWarnTicks && vitals && vitals.cpu_usage_pct >= 65 ? "1" : undefined}
                    style={{ opacity: vitals ? (i < Math.max(1, cpuWarnTicks) ? 0.95 : 0.25) : 0.2 }}
                  />
                ))}
              </div>
              <div className="mono" style={{ fontSize: 10, color: "var(--text-muted)" }}>
                {vitals
                  ? `RAM ${vitals.memory_usage_pct.toFixed(0)}% · ${vitals.active_workers} workers`
                  : "Waiting for /system/vitals"}
              </div>
            </div>

            <button
              type="button"
              className="crg-nav-btn"
              title="Command Palette (Ctrl+K)"
              onClick={() => setPaletteOpen(true)}
            >
              <Command size={14} />
              <span className="crg-hide-folded" style={{ flex: 1 }}>
                Palette
              </span>
              <span className="mono crg-hide-folded" style={{ fontSize: 10, color: "var(--text-muted)" }}>
                Ctrl+K
              </span>
            </button>
            <button
              type="button"
              className="crg-nav-btn"
              title="Sign Out"
              onClick={() => setSignOutConfirmOpen(true)}
            >
              <LogOut size={14} />
              <span className="crg-hide-folded">Sign Out</span>
            </button>
          </div>
        </aside>

        <div style={{ display: "flex", flexDirection: "column", minWidth: 0 }}>
          <header className="crg-topbar">
            <div style={{ display: "flex", gap: 10, alignItems: "center", flexWrap: "wrap" }}>
              <button
                type="button"
                className="crg-icon-btn mobile-menu-btn"
                aria-label="Open navigation menu"
                onClick={() => setMobileNavOpen(true)}
              >
                <Menu size={15} />
              </button>
              <button
                type="button"
                className="crg-icon-btn"
                aria-label={folded ? "Expand sidebar" : "Collapse sidebar"}
                onClick={toggleFolded}
              >
                {folded ? <PanelLeftOpen size={15} /> : <PanelLeftClose size={15} />}
              </button>
              <span style={{ fontSize: 13, fontWeight: 600 }}>{currentNav.label}</span>
              <button
                type="button"
                className="crg-search-pill"
                onClick={() => setPaletteOpen(true)}
              >
                <Search size={13} />
                <span>Jump or lookup tenant…</span>
                <kbd className="mono">Ctrl+K</kbd>
              </button>
            </div>

            <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
              <span
                className={`badge mono ${
                  envBadge.tone === "ok"
                    ? "badge-ok"
                    : envBadge.tone === "warn"
                      ? "badge-warn"
                      : ""
                }`}
                title={envBadge.title}
              >
                {envBadge.label}
              </span>
              <span className="badge mono">{session.actor_email}</span>
              <span className={`badge ${session.cf_access_verified ? "badge-ok" : "badge-warn"}`}>
                {session.cf_access_verified ? "Neon JWT + CF Access" : session.auth_mode}
              </span>
              {auditVerify ? (
                <span className={`badge ${auditVerify.verified ? "badge-ok" : "badge-danger"}`}>
                  Audit Chain: {auditVerify.verified ? "Verified" : "BROKEN"}
                </span>
              ) : null}
              {killSwitches?.global_drain_mode ? (
                <span className="badge badge-danger">
                  <ShieldAlert size={11} /> Global Drain Active
                </span>
              ) : null}
              <button
                type="button"
                className="crg-icon-btn"
                aria-label={`Switch to ${tint === "ambient" ? "minimal solid" : "ambient glass"} style`}
                title={`Surface style: ${tint}`}
                onClick={toggleTint}
              >
                {tint === "ambient" ? <Palette size={14} /> : <Contrast size={14} />}
              </button>
              <button
                type="button"
                className="crg-icon-btn"
                aria-label={`Switch to ${theme === "dark" ? "light" : "dark"} theme`}
                title={`Theme: ${theme}`}
                onClick={toggleTheme}
              >
                {theme === "dark" ? <Sun size={14} /> : <Moon size={14} />}
              </button>
            </div>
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

        <main style={{ padding: 20, maxWidth: 1360, width: "100%" }}>
          {view === "overview" ? (
            <OverviewView
              api={api}
              breakGlassActive={breakGlassTenantId !== null}
              onConfirm={setConfirmAction}
              onKillSwitchesChanged={setKillSwitches}
              onVitalsLoaded={setVitals}
              onNavigate={navigate}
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
          {view === "members" ? (
            <MembersView
              api={api}
              session={session}
              breakGlassActive={breakGlassTenantId !== null}
              onConfirm={setConfirmAction}
              onInspectTenant={(tid) => {
                setLookupTenantId(tid);
                navigate("tenants");
              }}
            />
          ) : null}
          {view === "website" ? (
            <WebsiteView
              api={api}
              breakGlassActive={breakGlassTenantId !== null}
              onConfirm={setConfirmAction}
              onNavigate={navigate}
            />
          ) : null}
          {view === "fleet" ? (
            <FleetProvidersView
              api={api}
              initialStatusFilter={fleetStatusFilter}
              onConfirm={setConfirmAction}
            />
          ) : null}
          {view === "telemetry" ? (
            <TelemetryView
              api={api}
              onConfirm={setConfirmAction}
              onInspectTenant={(tid) => {
                setLookupTenantId(tid);
                navigate("tenants");
              }}
              breakGlassReadonly={breakGlassTenantId !== null}
            />
          ) : null}
          {view === "support" ? (
            <SupportView
              api={api}
              onConfirm={setConfirmAction}
              onInspectTenant={(tid) => {
                setLookupTenantId(tid);
                navigate("tenants");
              }}
              breakGlassReadonly={breakGlassTenantId !== null}
            />
          ) : null}
          {view === "coupons" ? (
            <CouponsView
              api={api}
              onConfirm={setConfirmAction}
              breakGlassReadonly={breakGlassTenantId !== null}
            />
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

      {signOutConfirmOpen ? (
        <div
          role="dialog"
          aria-modal="true"
          style={{
            position: "fixed",
            inset: 0,
            zIndex: 75,
            background: "rgba(5, 7, 11, 0.72)",
            backdropFilter: "blur(6px)",
            display: "grid",
            placeItems: "center",
            padding: 16,
          }}
        >
          <div className="card" style={{ width: "100%", maxWidth: 380, display: "grid", gap: 12 }}>
            <h3 style={{ margin: 0, fontSize: 15, fontWeight: 600 }}>
              Sign Out of Mission Control?
            </h3>
            <p style={{ margin: 0, fontSize: 12, color: "var(--text-secondary)" }}>
              Clears your in-memory JWT session for <span className="mono">{session.actor_email}</span>
              {breakGlassTenantId ? " and exits your active break-glass view." : "."}
            </p>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" className="btn" onClick={() => setSignOutConfirmOpen(false)}>
                Cancel
              </button>
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => {
                  setSignOutConfirmOpen(false);
                  void handleSignOut();
                }}
              >
                <LogOut size={13} /> Sign Out
              </button>
            </div>
          </div>
        </div>
      ) : null}

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        onNavigate={navigate}
        onVerifyAudit={() => {
          void api
            .get<AdminAuditVerifyResponse>("/api/admin/audit-log/verify")
            .then(setAuditVerify);
        }}
        onLookupTenant={(tid) => {
          setLookupTenantId(tid);
          navigate("tenants");
        }}
      />
      </div>
    </div>
  );
}
