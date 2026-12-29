import React, { Suspense, useCallback, useEffect, useRef, useState } from "react";
import {
  CheckCircle2,
  KeyRound,
  Play,
  ShieldCheck,
  Terminal,
} from "lucide-react";
import { AccountLayout, type AccountNavKey } from "./components/AccountLayout";
import type { PendingApprovalsData } from "./components/ApprovalsView";
import { ConnectOrbitPanel } from "./components/ConnectOrbitPanel";
import { SectionSkeleton } from "./components/SectionSkeleton";
import { TwoFactorCard } from "./components/TwoFactorCard";
import { GatewayHandoffRunsPanel } from "./components/GatewayHandoffRunsPanel";
import type { ExecutionEventItem, WorkflowItem } from "./components/LiveRunsView";
import { OrbitSolarPreloader } from "./components/OrbitSolarPreloader";
import SpotlightCard from "./components/reactbits/SpotlightCard";

const ApiKeysView = React.lazy(() =>
  import("./components/ApiKeysView").then((m) => ({ default: m.ApiKeysView })),
);
const OrbitAuthPage = React.lazy(() =>
  import("./components/OrbitAuthPage").then((m) => ({ default: m.OrbitAuthPage })),
);
const OrbitCloudLanding = React.lazy(() =>
  import("./components/OrbitCloudLanding").then((m) => ({ default: m.OrbitCloudLanding })),
);

const ROUTE_FALLBACK = (
  <div style={{ minHeight: "100svh", background: "var(--bg-canvas)" }} aria-hidden="true" />
);

interface SafeShellMeta {
  workspaceName: string;
  userName: string;
  userEmail: string;
  avatarUrl: string | null;
  balanceDisplay: string;
  lastActiveNav: string;
}

const SHELL_META_KEY = "orbit_cloud_shell_meta";

function readSafeShellMeta(): SafeShellMeta | null {
  try {
    const raw = window.sessionStorage.getItem(SHELL_META_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<SafeShellMeta>;
    if (!parsed || typeof parsed !== "object") return null;
    return {
      workspaceName: typeof parsed.workspaceName === "string" ? parsed.workspaceName : "",
      userName: typeof parsed.userName === "string" ? parsed.userName : "",
      userEmail: typeof parsed.userEmail === "string" ? parsed.userEmail : "",
      avatarUrl: typeof parsed.avatarUrl === "string" ? parsed.avatarUrl : null,
      balanceDisplay: typeof parsed.balanceDisplay === "string" ? parsed.balanceDisplay : "",
      lastActiveNav: typeof parsed.lastActiveNav === "string" ? parsed.lastActiveNav : "dashboard",
    };
  } catch {
    return null;
  }
}

function writeSafeShellMeta(meta: SafeShellMeta): void {
  try {
    window.sessionStorage.setItem(SHELL_META_KEY, JSON.stringify(meta));
  } catch {
    // Non-fatal
  }
}

const ApprovalsView = React.lazy(() =>
  import("./components/ApprovalsView").then((m) => ({ default: m.ApprovalsView })),
);
const ConsoleCommandCenter = React.lazy(() =>
  import("./components/ConsoleCommandCenter").then((m) => ({ default: m.ConsoleCommandCenter })),
);
const ConsoleView = React.lazy(() =>
  import("./components/ConsoleView").then((m) => ({ default: m.ConsoleView })),
);
const DashboardView = React.lazy(() =>
  import("./components/DashboardView").then((m) => ({ default: m.DashboardView })),
);
const LiveRunsView = React.lazy(() =>
  import("./components/LiveRunsView").then((m) => ({ default: m.LiveRunsView })),
);
const OnboardingProfile = React.lazy(() =>
  import("./components/OnboardingProfile").then((m) => ({ default: m.OnboardingProfile })),
);
const OrbitCloudDocs = React.lazy(() =>
  import("./components/OrbitCloudDocs").then((m) => ({ default: m.OrbitCloudDocs })),
);
const ProfileSettingsView = React.lazy(() =>
  import("./components/ProfileSettingsView").then((m) => ({ default: m.ProfileSettingsView })),
);
const ProjectsDirectoryView = React.lazy(() =>
  import("./components/ProjectsDirectoryView").then((m) => ({ default: m.ProjectsDirectoryView })),
);
const GuardrailsView = React.lazy(() =>
  import("./components/GuardrailsView").then((m) => ({ default: m.GuardrailsView })),
);
const PlanInvoicesView = React.lazy(() =>
  import("./components/PlanInvoicesView").then((m) => ({ default: m.PlanInvoicesView })),
);
const UsageCreditsView = React.lazy(() =>
  import("./components/UsageCreditsView").then((m) => ({ default: m.UsageCreditsView })),
);
const UseCasesView = React.lazy(() =>
  import("./components/UseCasesView").then((m) => ({ default: m.UseCasesView })),
);
import {
  createConsoleApi,
  type ConsoleSummary,
  type GatewayRunRecord,
  type TenantDashboardData,
} from "./lib/consoleApi";
import { createCloudApi } from "./lib/cloudApi";
import {
  clearSwrSnapshot,
  probeLocalServicesHealth,
  readSwrSnapshot,
  retryWithBackoff,
  writeSwrSnapshot,
  type LocalServicesHealth,
} from "./lib/resilience";
import { useActionLock } from "./lib/useActionLock";
import { useUndoableAction } from "./lib/useUndoableAction";
import { useToast } from "./components/ToastProvider";
import { useCloudStream } from "./lib/useCloudStream";
import type { NotificationPreferences } from "./lib/profileForm";
import { type DisplayUnit, formatMoney } from "./lib/units";
import {
  bootstrapAuthSession,
  fetchJwtFromTokenEndpoint,
  signOutNeon,
  type NeonSessionUser,
} from "./lib/neonAuth";
import {
  captureHandoffFromWindow,
  clearStoredHandoff,
  type CloudHandoffState,
} from "./lib/handoff";

type AuthState = "checking" | "unauthenticated" | "bootstrap_error" | "needs_onboarding" | "authenticated";
type SdkTab = "python" | "typescript" | "curl";

interface ActivationStatusDto {
  onboarding_completed: boolean;
  byok_configured: boolean;
  guardrails_configured: boolean;
  api_key_minted: boolean;
  first_governed_request_received: boolean;
  first_request_at?: string | null;
  completed_steps: number;
  total_steps: number;
}

interface TenantMemberDto {
  member_id: string;
  tenant_id: string;
  email: string;
  role: string;
  status: string;
  joined_at: string;
}

interface TenantInviteDto {
  invite_id: string;
  tenant_id: string;
  email: string;
  role: string;
  status: string;
  expires_at: string;
}

interface WorkspaceOption {
  tenant_id: string;
  role: string;
  is_personal: boolean;
}

interface BillingInvoiceDto {
  invoice_id: string;
  invoice_number: string;
  fy_code: string;
  sequence_no: number;
  tenant_id: string;
  external_ref: string;
  provider: string;
  external_payment_id: string;
  document_kind: string;
  tax_mode: string;
  currency: string;
  taxable_minor_units: number;
  cgst_minor_units: number;
  sgst_minor_units: number;
  igst_minor_units: number;
  total_minor_units: number;
  credited_nano_usd: number;
  sac_code: string;
  reverse_charge: boolean;
  place_of_supply: string;
  supplier_snapshot_json: Record<string, unknown>;
  buyer_snapshot_json: Record<string, unknown>;
  line_description: string;
  issued_at: string;
}

declare global {
  interface Window {
    Razorpay?: new (opts: Record<string, unknown>) => { open: () => void };
  }
}

function loadRazorpayCheckoutScript(): Promise<void> {
  if (window.Razorpay) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const s = document.createElement("script");
    s.src = "https://checkout.razorpay.com/v1/checkout.js";
    s.async = true;
    s.onload = () => resolve();
    s.onerror = () => reject(new Error("Failed to load Razorpay Checkout JS"));
    document.head.appendChild(s);
  });
}

function fmtMoney(minorUnits: number, currency: string): string {
  const major = (minorUnits / 100).toFixed(2);
  return currency === "INR" ? `₹${major}` : `$${major}`;
}

// Standalone deployments (when cloud/ is hosted separately from site/) should set VITE_SITE_URL.
const SITE_BASE = (
  (import.meta.env.VITE_SITE_URL as string | undefined) || ""
).replace(/\/+$/, "");

const RETURN_TO_STORAGE_KEY = "orbit_cloud_return_to_v1";

function stripAppBase(pathname: string): string {
  if (pathname === "/app" || pathname === "/app/") return "/";
  if (pathname.startsWith("/app/")) return pathname.slice(4);
  return pathname;
}

function appRoute(subpath: string): string {
  const clean = subpath.startsWith("/") ? subpath : `/${subpath}`;
  return `/app${clean}`;
}

function resolveAccountNavFromPath(subPath: string): AccountNavKey {
  if (subPath.startsWith("/dashboard")) return "dashboard";
  if (subPath.startsWith("/console")) return "console";
  if (subPath.startsWith("/runs")) return "runs";
  if (subPath.startsWith("/approvals")) return "approvals";
  if (subPath.startsWith("/api-keys") || subPath.startsWith("/keys")) return "api-keys";
  if (subPath.startsWith("/provider-keys")) return "provider-keys";
  if (subPath.startsWith("/projects")) return "projects";
  if (subPath.startsWith("/mcp")) return "mcp";
  if (subPath.startsWith("/guardrails")) return "guardrails";
  if (subPath.startsWith("/credits") || subPath.startsWith("/recharge")) return "credits";
  if (subPath.startsWith("/billing")) return "billing";
  if (subPath.startsWith("/members")) return "members";
  if (subPath.startsWith("/general")) return "general";
  if (subPath.startsWith("/security")) return "security";
  if (subPath.startsWith("/notifications")) return "notifications";
  if (subPath.startsWith("/privacy")) return "privacy";
  return "profile";
}

function isProtectedSubPath(subPath: string): boolean {
  return (
    subPath.startsWith("/profile") ||
    subPath.startsWith("/dashboard") ||
    subPath.startsWith("/console") ||
    subPath.startsWith("/runs") ||
    subPath.startsWith("/approvals") ||
    subPath.startsWith("/api-keys") ||
    subPath.startsWith("/keys") ||
    subPath.startsWith("/provider-keys") ||
    subPath.startsWith("/projects") ||
    subPath.startsWith("/mcp") ||
    subPath.startsWith("/guardrails") ||
    subPath.startsWith("/credits") ||
    subPath.startsWith("/recharge") ||
    subPath.startsWith("/billing") ||
    subPath.startsWith("/members") ||
    subPath.startsWith("/general") ||
    subPath.startsWith("/security") ||
    subPath.startsWith("/notifications") ||
    subPath.startsWith("/privacy")
  );
}

interface ProviderKeyMeta {
  provider: string;
  key_hint: string;
  updated_at: string;
}

interface LedgerEntry {
  entry_id: string;
  kind: string;
  amount_nano_usd: number;
  balance_after_nano_usd: number;
  external_ref?: string;
  description: string;
  created_at: string;
}

interface BootstrapPayload {
  tenant_id: string;
  email: string;
  orbit_api_base_url: string;
  checkout_links: {
    usd_25: string;
    usd_100: string;
    usd_500: string;
    inr_link: string;
  };
  credits: {
    balance_nano_usd?: number;
    enforced?: boolean;
    ledger?: LedgerEntry[];
  };
  provider_keys: {
    keys?: ProviderKeyMeta[];
  };
  guardrails: {
    pii_mode?: string;
    pii_preset?: string;
    daily_spend_cap_nano_usd?: number;
    enforce_loop_healing?: boolean;
  };
  onboarding_completed?: boolean;
  profile?: {
    tenant_id: string;
    account_type: "individual" | "organization";
    workspace_name: string;
    display_name?: string;
    avatar_url?: string;
    notification_preferences?: NotificationPreferences;
    workspace_slug?: string;
    organization_name?: string;
    role_title?: string;
    team_size?: string;
    compliance_preset?: string;
    onboarding_completed: boolean;
    consent?: {
      consent_version: string;
      consented_at: string;
    };
    billing?: {
      legal_entity_name?: string;
      billing_email?: string;
      country_code?: string;
      state_code?: string;
      billing_address?: string;
      phone?: string;
      gstin?: string;
    };
  } | null;
}

interface ApiKeyItem {
  key_id: string;
  tenant_id?: string;
  name: string;
  project_id?: string | null;
  key_prefix: string;
  masked_key?: string;
  retrievable?: boolean;
  roles: string[];
  revoked_at?: string | null;
  last_used_at?: string | null;
  created_at: string;
}

function formatUsd(nanoUsd: number | undefined): string {
  const val = (nanoUsd ?? 0) / 1_000_000_000;
  return `$${val.toFixed(4)}`;
}

function AppInner() {
  const neonAuthUrl = import.meta.env.VITE_NEON_AUTH_URL as string | undefined;
  const [devEmail, setDevEmail] = useState<string>(
    () => localStorage.getItem("orbit_cloud_dev_email") ?? "",
  );
  const [jwtToken, setJwtToken] = useState<string>(
    () => localStorage.getItem("orbit_cloud_jwt") ?? "",
  );
  const [sessionUser, setSessionUser] = useState<NeonSessionUser | null>(null);
  const [authState, setAuthState] = useState<AuthState>("checking");
  const [authDiagnostic, setAuthDiagnostic] = useState<string | null>(null);
  const [bootstrapErrorMsg, setBootstrapErrorMsg] = useState<string | null>(null);
  const [advancedMode, setAdvancedMode] = useState(false);
  const [unit, setUnit] = useState<DisplayUnit>("coins");
  const [consoleSummary, setConsoleSummary] = useState<ConsoleSummary | null>(null);
  const [consoleLoading, setConsoleLoading] = useState(false);
  const [dashboardData, setDashboardData] = useState<TenantDashboardData | null>(null);
  const [dashboardLoading, setDashboardLoading] = useState(false);
  const [dashboardError, setDashboardError] = useState<string | null>(null);
  const [dashRange, setDashRange] = useState<"today" | "7d" | "30d" | "custom">("7d");
  const [dashProjectId, setDashProjectId] = useState<string>("all");
  const [dashCustomFrom, setDashCustomFrom] = useState("");
  const [dashCustomTo, setDashCustomTo] = useState("");
  const [sdkTab, setSdkTab] = useState<SdkTab>("python");

  const [bootstrap, setBootstrap] = useState<BootstrapPayload | null>(null);
  const [apiKeys, setApiKeys] = useState<ApiKeyItem[]>([]);
  const [showConnectStudio, setShowConnectStudio] = useState<boolean>(false);
  const [dailyCapUsd, setDailyCapUsd] = useState("25");
  const [loopHealing, setLoopHealing] = useState(true);
  const [testResult, setTestResult] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const [handoff] = useState<CloudHandoffState | null>(() => captureHandoffFromWindow());
  const [currentSubPath, setCurrentSubPath] = useState<string>(() => {
    const sub = stripAppBase(window.location.pathname);
    const intent = new URLSearchParams(window.location.search).get("intent");
    if ((sub === "/" || sub === "") && (intent === "login" || intent === "signup" || intent === "credits")) {
      return "/login";
    }
    return sub;
  });
  const [accountNav, setAccountNav] = useState<AccountNavKey>(() =>
    resolveAccountNavFromPath(stripAppBase(window.location.pathname)),
  );
  const [notifMsg, setNotifMsg] = useState<string | null>(null);
  const [notifBusy, setNotifBusy] = useState(false);
  const [optimisticNotifPrefs, setOptimisticNotifPrefs] = useState<NotificationPreferences | null>(null);
  const [approvalsData, setApprovalsData] = useState<PendingApprovalsData | null>(null);
  const [approvalsLoading, setApprovalsLoading] = useState(false);
  const [approvalsError, setApprovalsError] = useState<string | null>(null);
  const [workflowsData, setWorkflowsData] = useState<WorkflowItem[]>([]);
  const [workflowsLoading, setWorkflowsLoading] = useState(false);
  const [workflowsError, setWorkflowsError] = useState<string | null>(null);
  const [gatewayRunsData, setGatewayRunsData] = useState<GatewayRunRecord[]>([]);
  const [gatewayRunsLoading, setGatewayRunsLoading] = useState(false);
  const [gatewayRunsError, setGatewayRunsError] = useState<string | null>(null);
  const [gatewayRunsProjectFilter, setGatewayRunsProjectFilter] = useState<string>("all");
  const [auditRange, setAuditRange] = useState<"24h" | "7d" | "30d" | "all">("7d");
  const [auditResult, setAuditResult] = useState<{
    event_count: number;
    exported_at: string;
    sha256_digest: string;
  } | null>(null);
  const [auditBusy, setAuditBusy] = useState(false);
  const [auditErr, setAuditErr] = useState<string | null>(null);
  const [copiedAuditDigest, setCopiedAuditDigest] = useState(false);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [notifIsErr, setNotifIsErr] = useState(false);
  const [reconnectingState, setReconnectingState] = useState<{ retryInSecs: number } | null>(null);
  const [localHealth, setLocalHealth] = useState<LocalServicesHealth | null>(null);
  const [coldRetrySecs, setColdRetrySecs] = useState<number>(6);
  const [profileDirty, setProfileDirty] = useState(false);
  const [pendingNavTarget, setPendingNavTarget] = useState<string | null>(null);
  const [showSignOutConfirm, setShowSignOutConfirm] = useState(false);
  const { runWithLock } = useActionLock();
  const runUndoable = useUndoableAction();
  const { pushToast } = useToast();

  const portalAbortRef = useRef<AbortController | null>(null);
  const portalSeqRef = useRef(0);
  const summaryAbortRef = useRef<AbortController | null>(null);
  const summarySeqRef = useRef(0);
  const dashAbortRef = useRef<AbortController | null>(null);
  const dashSeqRef = useRef(0);
  const approvalsAbortRef = useRef<AbortController | null>(null);
  const approvalsSeqRef = useRef(0);
  const runsAbortRef = useRef<AbortController | null>(null);
  const runsSeqRef = useRef(0);
  const sseResyncTimerRef = useRef<number | null>(null);
  const scrollPositionsRef = useRef<Map<string, number>>(new Map());

  const navigateApp = useCallback((subpath: string, replace = false) => {
    const clean = subpath.startsWith("/") ? subpath : `/${subpath}`;
    const prev = stripAppBase(window.location.pathname);
    scrollPositionsRef.current.set(prev, window.scrollY);
    setCurrentSubPath(clean);
    setAccountNav(resolveAccountNavFromPath(clean));
    if (replace) {
      window.history.replaceState(null, "", appRoute(clean));
    } else {
      window.history.pushState(null, "", appRoute(clean));
      window.scrollTo({ top: 0, behavior: "auto" });
    }
  }, []);

  const requestNavigateApp = useCallback(
    (subpath: string, replace = false) => {
      if (profileDirty && !replace) {
        setPendingNavTarget(subpath);
        return;
      }
      navigateApp(subpath, replace);
    },
    [profileDirty, navigateApp],
  );

  useEffect(() => {
    if (!profileDirty) return;
    const onBeforeUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onBeforeUnload);
    return () => window.removeEventListener("beforeunload", onBeforeUnload);
  }, [profileDirty]);

  useEffect(() => {
    const onPageShow = (e: PageTransitionEvent) => {
      if (!e.persisted) return;
      const hasAuth =
        Boolean(localStorage.getItem("orbit_cloud_jwt")) ||
        Boolean(localStorage.getItem("orbit_cloud_dev_email"));
      if (!hasAuth) {
        clearSwrSnapshot();
        setJwtToken("");
        setDevEmail("");
        setBootstrap(null);
        setConsoleSummary(null);
        setDashboardData(null);
        setAuthState("unauthenticated");
        navigateApp("/", true);
      }
    };
    window.addEventListener("pageshow", onPageShow);
    return () => window.removeEventListener("pageshow", onPageShow);
  }, [navigateApp]);

  useEffect(() => {
    const onVitePreloadError = () => {
      try {
        if (!window.sessionStorage.getItem("orbit_chunk_reload_once")) {
          window.sessionStorage.setItem("orbit_chunk_reload_once", "1");
          window.location.reload();
        }
      } catch {
        // ignore
      }
    };
    window.addEventListener("vite:preloadError", onVitePreloadError);
    return () => window.removeEventListener("vite:preloadError", onVitePreloadError);
  }, []);

  useEffect(() => {
    const onPop = () => {
      const p = stripAppBase(window.location.pathname);
      setCurrentSubPath(p);
      setAccountNav(resolveAccountNavFromPath(p));
      const savedY = scrollPositionsRef.current.get(p);
      if (typeof savedY === "number") {
        window.requestAnimationFrame(() => {
          window.scrollTo({ top: savedY, behavior: "auto" });
        });
      }
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  useEffect(() => {
    if (!jwtToken && !devEmail && authState === "unauthenticated") {
      if (isProtectedSubPath(currentSubPath)) {
        try {
          window.sessionStorage.setItem(RETURN_TO_STORAGE_KEY, currentSubPath);
        } catch {
          // ignore
        }
        navigateApp("/login", true);
      } else if (currentSubPath.startsWith("/onboarding")) {
        navigateApp("/login", true);
      }
    }
  }, [jwtToken, devEmail, authState, currentSubPath, navigateApp]);
  const [signupConsent, setSignupConsent] = useState(false);

  const [checkoutTab, setCheckoutTab] = useState<"inr" | "usd">(
    () => (handoff?.currency === "USD" ? "usd" : "inr"),
  );
  const [checkoutMsg, setCheckoutMsg] = useState<string | null>(null);
  const [invoices, setInvoices] = useState<BillingInvoiceDto[]>([]);
  const [selectedInvoice, setSelectedInvoice] = useState<BillingInvoiceDto | null>(null);
  const [deleteConfirmInput, setDeleteConfirmInput] = useState("");
  const [privacyMsg, setPrivacyMsg] = useState<string | null>(null);
  const [activation, setActivation] = useState<ActivationStatusDto | null>(null);
  const [members, setMembers] = useState<TenantMemberDto[]>([]);
  const [invites, setInvites] = useState<TenantInviteDto[]>([]);
  const [workspaces, setWorkspaces] = useState<WorkspaceOption[]>([]);
  const [activeWorkspace, setActiveWorkspace] = useState<string>("");
  const [inviteEmail, setInviteEmail] = useState("");
  const [inviteRole, setInviteRole] = useState("developer");
  const [latestInviteUrl, setLatestInviteUrl] = useState<string | null>(null);
  const [teamMsg, setTeamMsg] = useState<string | null>(null);

  const authHeaders = useCallback((): Record<string, string> => {
    const h: Record<string, string> = { "content-type": "application/json" };
    if (jwtToken) {
      h["authorization"] = `Bearer ${jwtToken}`;
    } else if (devEmail) {
      h["x-orbit-dev-user"] = devEmail;
    }
    if (activeWorkspace) {
      h["x-orbit-workspace-tenant"] = activeWorkspace;
    }
    return h;
  }, [jwtToken, devEmail, activeWorkspace]);

  const cloudFetch = useCallback(
    async (
      path: string,
      init: RequestInit = {},
      idempotencyKey?: string,
    ): Promise<Response> => {
      const buildHeaders = (tok: string): Record<string, string> => {
        const h: Record<string, string> = {
          "content-type": "application/json",
          ...(init.headers as Record<string, string> | undefined),
        };
        if (idempotencyKey) {
          h["idempotency-key"] = idempotencyKey;
        }
        if (tok) {
          h["authorization"] = `Bearer ${tok}`;
        } else if (devEmail) {
          h["x-orbit-dev-user"] = devEmail;
        }
        if (activeWorkspace) {
          h["x-orbit-workspace-tenant"] = activeWorkspace;
        }
        return h;
      };
      const res = await fetch(path, { ...init, headers: buildHeaders(jwtToken) });
      if (res.status === 401 && !devEmail) {
        const refreshed = await fetchJwtFromTokenEndpoint(neonAuthUrl || "/api/neon-auth");
        if (refreshed) {
          localStorage.setItem("orbit_cloud_jwt", refreshed);
          setJwtToken(refreshed);
          return fetch(path, { ...init, headers: buildHeaders(refreshed) });
        }
      }
      return res;
    },
    [jwtToken, devEmail, activeWorkspace, neonAuthUrl],
  );

  const cloudApi = React.useMemo(
    () =>
      createCloudApi({
        getJwt: () => jwtToken,
        setJwt: (next) => {
          localStorage.setItem("orbit_cloud_jwt", next);
          setJwtToken(next);
        },
        getDevEmail: () => devEmail,
        getWorkspaceTenant: () => activeWorkspace,
        neonAuthBaseUrl: neonAuthUrl || "/api/neon-auth",
        onSessionExpired: () => {
          localStorage.removeItem("orbit_cloud_jwt");
          setJwtToken("");
          setBootstrap(null);
          setAuthState("unauthenticated");
          setAuthDiagnostic("Your session expired. Please sign in again.");
          navigateApp("/login", true);
        },
      }),
    [jwtToken, devEmail, activeWorkspace, neonAuthUrl, navigateApp],
  );

  const consoleApi = React.useMemo(
    () =>
      createConsoleApi(authHeaders, {
        refreshJwt: async () => {
          if (devEmail) return null;
          const refreshed = await fetchJwtFromTokenEndpoint(neonAuthUrl || "/api/neon-auth");
          if (refreshed) {
            localStorage.setItem("orbit_cloud_jwt", refreshed);
            setJwtToken(refreshed);
          }
          return refreshed;
        },
      }),
    [authHeaders, devEmail, neonAuthUrl],
  );

  const loadConsoleSummary = useCallback(async () => {
    if (authState !== "authenticated") return;
    summaryAbortRef.current?.abort();
    const ac = new AbortController();
    summaryAbortRef.current = ac;
    const seq = ++summarySeqRef.current;
    setConsoleLoading(true);
    try {
      const s = await consoleApi.getSummary(ac.signal);
      if (seq !== summarySeqRef.current || ac.signal.aborted) return;
      setConsoleSummary(s);
    } catch (e) {
      if (ac.signal.aborted || (e instanceof DOMException && e.name === "AbortError")) return;
      // Non-fatal: ConsoleView displays inline error if actions fail
    } finally {
      if (seq === summarySeqRef.current) setConsoleLoading(false);
    }
  }, [authState, consoleApi]);

  const loadDashboard = useCallback(async (bustCache = false) => {
    if (authState !== "authenticated") return;
    dashAbortRef.current?.abort();
    const ac = new AbortController();
    dashAbortRef.current = ac;
    const seq = ++dashSeqRef.current;
    setDashboardLoading(true);
    setDashboardError(null);
    try {
      const d = await consoleApi.getDashboard(
        {
          range: dashRange,
          from: dashRange === "custom" && dashCustomFrom ? `${dashCustomFrom}T00:00:00Z` : undefined,
          to: dashRange === "custom" && dashCustomTo ? `${dashCustomTo}T23:59:59Z` : undefined,
          project_id: dashProjectId,
          bustCache,
        },
        ac.signal,
      );
      if (seq !== dashSeqRef.current || ac.signal.aborted) return;
      setDashboardData(d);
    } catch (e) {
      if (ac.signal.aborted || (e instanceof DOMException && e.name === "AbortError")) return;
      setDashboardError(e instanceof Error ? e.message : "Failed to load dashboard");
    } finally {
      if (seq === dashSeqRef.current) setDashboardLoading(false);
    }
  }, [authState, consoleApi, dashRange, dashCustomFrom, dashCustomTo, dashProjectId]);

  useEffect(() => {
    if (authState === "authenticated") {
      void loadConsoleSummary();
    }
  }, [authState, loadConsoleSummary]);

  useEffect(() => {
    if (authState === "authenticated" && accountNav === "dashboard") {
      void loadDashboard();
    }
  }, [authState, accountNav, loadDashboard]);

  const loadApprovals = useCallback(async () => {
    if (authState !== "authenticated" || !bootstrap?.onboarding_completed) return;
    approvalsAbortRef.current?.abort();
    const ac = new AbortController();
    approvalsAbortRef.current = ac;
    const seq = ++approvalsSeqRef.current;
    setApprovalsLoading(true);
    setApprovalsError(null);
    try {
      const d = await cloudApi.getPendingApprovals<PendingApprovalsData>(ac.signal);
      if (seq !== approvalsSeqRef.current || ac.signal.aborted) return;
      setApprovalsData(d);
    } catch (e) {
      if (ac.signal.aborted || (e instanceof DOMException && e.name === "AbortError")) return;
      setApprovalsError(e instanceof Error ? e.message : "Failed to load pending approvals");
    } finally {
      if (seq === approvalsSeqRef.current) setApprovalsLoading(false);
    }
  }, [authState, bootstrap?.onboarding_completed, cloudApi]);

  const loadWorkflows = useCallback(async () => {
    if (authState !== "authenticated" || !bootstrap?.onboarding_completed) return;
    runsAbortRef.current?.abort();
    const ac = new AbortController();
    runsAbortRef.current = ac;
    const seq = ++runsSeqRef.current;
    setWorkflowsLoading(true);
    setWorkflowsError(null);
    try {
      const res = await cloudApi.listWorkflows<{ workflows?: WorkflowItem[] }>(undefined, ac.signal);
      if (seq !== runsSeqRef.current || ac.signal.aborted) return;
      setWorkflowsData(res.workflows ?? []);
    } catch (e) {
      if (ac.signal.aborted || (e instanceof DOMException && e.name === "AbortError")) return;
      setWorkflowsError(e instanceof Error ? e.message : "Failed to load workflows");
    } finally {
      if (seq === runsSeqRef.current) setWorkflowsLoading(false);
    }
  }, [authState, bootstrap?.onboarding_completed, cloudApi]);

  const { status: cloudStreamStatus } = useCloudStream({
    enabled:
      authState === "authenticated" &&
      Boolean(bootstrap?.onboarding_completed) &&
      (accountNav === "runs" || accountNav === "approvals"),
    getJwt: () => jwtToken,
    setJwt: (next) => {
      localStorage.setItem("orbit_cloud_jwt", next);
      setJwtToken(next);
    },
    getDevEmail: () => devEmail,
    workspaceTenant: activeWorkspace,
    neonAuthBaseUrl: neonAuthUrl || "/api/neon-auth",
    onResync: () => {
      if (sseResyncTimerRef.current !== null) {
        window.clearTimeout(sseResyncTimerRef.current);
      }
      sseResyncTimerRef.current = window.setTimeout(() => {
        sseResyncTimerRef.current = null;
        void loadApprovals();
        void loadWorkflows();
      }, 450);
    },
  });

  useEffect(() => {
    return () => {
      if (sseResyncTimerRef.current !== null) {
        window.clearTimeout(sseResyncTimerRef.current);
        sseResyncTimerRef.current = null;
      }
    };
  }, []);

  const loadGatewayRuns = useCallback(
    async (projectId: string = gatewayRunsProjectFilter) => {
      if (authState !== "authenticated" || !bootstrap?.onboarding_completed) return;
      setGatewayRunsLoading(true);
      setGatewayRunsError(null);
      try {
        const res = await consoleApi.listGatewayRuns({ project_id: projectId, limit: 50 });
        setGatewayRunsData(res.runs ?? []);
      } catch (e) {
        setGatewayRunsError(e instanceof Error ? e.message : "Failed to load gateway handoffs");
      } finally {
        setGatewayRunsLoading(false);
      }
    },
    [authState, bootstrap?.onboarding_completed, consoleApi, gatewayRunsProjectFilter],
  );

  useEffect(() => {
    if (authState === "authenticated" && bootstrap?.onboarding_completed) {
      void loadApprovals();
      if (accountNav === "runs") {
        void loadWorkflows();
        void loadGatewayRuns(gatewayRunsProjectFilter);
      }
    }
  }, [
    authState,
    bootstrap?.onboarding_completed,
    accountNav,
    loadApprovals,
    loadWorkflows,
    loadGatewayRuns,
    gatewayRunsProjectFilter,
  ]);

  const bootstrapRef = useRef(bootstrap);
  bootstrapRef.current = bootstrap;

  const loadPortal = useCallback(
    async (overrideToken?: string) => {
      const activeJwt = overrideToken ?? jwtToken;
      if (!activeJwt && !devEmail) return;
      portalAbortRef.current?.abort();
      const ac = new AbortController();
      portalAbortRef.current = ac;
      const seq = ++portalSeqRef.current;

      setBusy(true);
      setErrorMsg(null);
      setBootstrapErrorMsg(null);
      try {
        const makeHeaders = (tok: string): Record<string, string> => {
          const h: Record<string, string> = { "content-type": "application/json" };
          if (tok) h["authorization"] = `Bearer ${tok}`;
          else if (devEmail) h["x-orbit-dev-user"] = devEmail;
          if (activeWorkspace) h["x-orbit-workspace-tenant"] = activeWorkspace;
          return h;
        };

        let effectiveJwt = activeJwt;
        const res = await retryWithBackoff<Response>(
          async ({ signal }) => {
            let attemptRes = await fetch("/api/cloud/bootstrap", {
              method: "POST",
              headers: makeHeaders(effectiveJwt),
              signal,
            });
            if (attemptRes.status === 401 && !devEmail) {
              const refreshed = await fetchJwtFromTokenEndpoint(neonAuthUrl || "/api/neon-auth");
              if (refreshed) {
                effectiveJwt = refreshed;
                localStorage.setItem("orbit_cloud_jwt", refreshed);
                setJwtToken(refreshed);
                attemptRes = await fetch("/api/cloud/bootstrap", {
                  method: "POST",
                  headers: makeHeaders(refreshed),
                  signal,
                });
              }
            }
            if (
              attemptRes.status === 502 ||
              attemptRes.status === 503 ||
              attemptRes.status === 504 ||
              attemptRes.status === 429
            ) {
              const body = (await attemptRes.clone().json().catch(() => ({}))) as {
                code?: string;
                error?: string;
                message?: string;
              };
              const err = new Error(body.message || `Bootstrap failed (${attemptRes.status})`) as Error & {
                status: number;
                code?: string;
                retryAfter: string | null;
              };
              err.status = attemptRes.status;
              err.code = body.code || body.error;
              err.retryAfter = attemptRes.headers?.get?.("retry-after") ?? null;
              throw err;
            }
            return attemptRes;
          },
          { maxRetries: 4, timeoutMs: 12_000, signal: ac.signal },
        );

        if (seq !== portalSeqRef.current || ac.signal.aborted) return;

        if (res.status === 401 && !devEmail) {
          localStorage.removeItem("orbit_cloud_jwt");
          setJwtToken("");
          setBootstrap(null);
          setAuthState("unauthenticated");
          setAuthDiagnostic("Your session expired. Please sign in again.");
          navigateApp("/login", true);
          return;
        }

        if (!res.ok) {
          const err = (await res.json().catch(() => ({}))) as { message?: string; code?: string };
          const fallbackMsg =
            res.status === 500
              ? "Cloud Worker BFF (127.0.0.1:8787) or orbitd (127.0.0.1:8080) is not running. Start the local stack with .\\scripts\\dev-stack.ps1 and click Retry Now."
              : `Bootstrap failed (${res.status})`;
          throw new Error(err.message ?? fallbackMsg);
        }
        const data = (await res.json()) as BootstrapPayload;
        if (seq !== portalSeqRef.current || ac.signal.aborted) return;
        setBootstrap(data);
        setReconnectingState(null);
        setLocalHealth(null);
        setAuthState(data.onboarding_completed ? "authenticated" : "needs_onboarding");

        const userSub = sessionUser?.id || sessionUser?.email || data.email || devEmail;
        if (userSub) {
          writeSwrSnapshot(userSub, {
            onboarding_completed: data.onboarding_completed,
            tenant_id: data.tenant_id,
            email: data.email,
            display_name: data.profile?.display_name ?? sessionUser?.name,
            workspace_name: data.profile?.workspace_name,
            account_type: data.profile?.account_type,
            last_route: stripAppBase(window.location.pathname),
          });
        }
        const subPath = stripAppBase(window.location.pathname);
        if (data.onboarding_completed) {
          if (handoff?.intent === "credits") {
            if (handoff.currency === "USD") setCheckoutTab("usd");
            else if (handoff.currency === "INR") setCheckoutTab("inr");
            navigateApp("/credits", true);
            clearStoredHandoff();
          } else if (handoff?.intent === "mcp") {
            setShowConnectStudio(true);
            navigateApp("/mcp", true);
            clearStoredHandoff();
          } else if (subPath.startsWith("/onboarding")) {
            clearStoredHandoff();
            navigateApp("/profile", true);
          } else if (subPath.startsWith("/login") || subPath.startsWith("/auth/callback")) {
            let returnTo: string | null = null;
            try {
              returnTo = window.sessionStorage.getItem(RETURN_TO_STORAGE_KEY);
              if (returnTo) window.sessionStorage.removeItem(RETURN_TO_STORAGE_KEY);
            } catch {
              // ignore
            }
            if (returnTo && isProtectedSubPath(returnTo)) {
              navigateApp(returnTo, true);
            } else {
              navigateApp("/", true);
            }
          }
        } else if (
          subPath.startsWith("/login") ||
          subPath.startsWith("/auth/callback") ||
          isProtectedSubPath(subPath)
        ) {
          navigateApp("/onboarding", true);
        }
      if (data.guardrails?.daily_spend_cap_nano_usd) {
        setDailyCapUsd(String(data.guardrails.daily_spend_cap_nano_usd / 1_000_000_000));
      }
      if (typeof data.guardrails?.enforce_loop_healing === "boolean") {
        setLoopHealing(data.guardrails.enforce_loop_healing);
      }

      const postHeaders = makeHeaders(effectiveJwt);
      const [keysRes, invRes, actRes, teamRes, wsRes] = await Promise.all([
        fetch("/api/cloud/api-keys", { headers: postHeaders }),
        fetch("/api/cloud/invoices", { headers: postHeaders }),
        fetch("/api/cloud/activation", { headers: postHeaders }),
        fetch("/api/cloud/team", { headers: postHeaders }),
        fetch("/api/cloud/workspaces", { headers: postHeaders }),
      ]);
      if (keysRes.ok) {
        const kd = (await keysRes.json()) as { keys?: ApiKeyItem[] };
        setApiKeys(kd.keys ?? []);
      }
      if (invRes.ok) {
        const iv = (await invRes.json()) as { invoices?: BillingInvoiceDto[] };
        setInvoices(iv.invoices ?? []);
      }
      if (actRes.ok) {
        setActivation((await actRes.json()) as ActivationStatusDto);
      }
      if (teamRes.ok) {
        const tm = (await teamRes.json()) as { members?: TenantMemberDto[]; invites?: TenantInviteDto[] };
        setMembers(tm.members ?? []);
        setInvites(tm.invites ?? []);
      }
      if (wsRes.ok) {
        const ws = (await wsRes.json()) as { workspaces?: WorkspaceOption[] };
        setWorkspaces(ws.workspaces ?? []);
      }

      const inviteToken = new URLSearchParams(window.location.search).get("invite");
      if (inviteToken) {
        const accRes = await fetch("/api/cloud/team/invites/accept", {
          method: "POST",
          headers: postHeaders,
          body: JSON.stringify({ invite_token: inviteToken }),
        });
        if (accRes.ok) {
          const acc = (await accRes.json()) as { tenant_id?: string };
          if (acc.tenant_id) setActiveWorkspace(acc.tenant_id);
          setTeamMsg("Workspace invite accepted.");
          window.history.replaceState({}, "", window.location.pathname);
        }
      }
    } catch (e) {
      if (ac.signal.aborted || (e instanceof DOMException && e.name === "AbortError")) return;
      const msg = e instanceof Error ? e.message : "Failed to load portal";
      setErrorMsg(msg);
      setBootstrapErrorMsg(msg);
      void probeLocalServicesHealth().then((h) => {
        if (seq === portalSeqRef.current) setLocalHealth(h);
      });
      const userSub = sessionUser?.id || sessionUser?.email || devEmail || "";
      const hasWarmCache = Boolean(bootstrapRef.current) || Boolean(userSub && readSwrSnapshot(userSub));
      if (hasWarmCache && bootstrapRef.current) {
        setReconnectingState({ retryInSecs: 6 });
      } else {
        setColdRetrySecs(6);
        setAuthState("bootstrap_error");
      }
    } finally {
      if (seq === portalSeqRef.current) setBusy(false);
    }
  }, [jwtToken, devEmail, neonAuthUrl, activeWorkspace, handoff, sessionUser, navigateApp]);

  useEffect(() => {
    if (jwtToken || devEmail) {
      void loadPortal();
    }
  }, [jwtToken, devEmail, loadPortal]);

  useEffect(() => {
    if (!reconnectingState && authState !== "bootstrap_error") return;
    const onHeal = () => {
      if (document.visibilityState === "hidden") return;
      cloudApi.circuitBreaker.reset();
      void loadPortal();
    };
    window.addEventListener("online", onHeal);
    document.addEventListener("visibilitychange", onHeal);
    const timer = window.setInterval(() => {
      if (reconnectingState) {
        setReconnectingState((prev) => {
          if (!prev) return null;
          if (prev.retryInSecs <= 1) {
            cloudApi.circuitBreaker.reset();
            void loadPortal();
            return { retryInSecs: 8 };
          }
          return { retryInSecs: prev.retryInSecs - 1 };
        });
      } else if (authState === "bootstrap_error") {
        setColdRetrySecs((prev) => {
          if (prev <= 1) {
            cloudApi.circuitBreaker.reset();
            void loadPortal();
            return 8;
          }
          return prev - 1;
        });
      }
    }, 1000);
    return () => {
      window.removeEventListener("online", onHeal);
      document.removeEventListener("visibilitychange", onHeal);
      window.clearInterval(timer);
    };
  }, [reconnectingState, authState, cloudApi, loadPortal]);

  useEffect(() => {
    let cancelled = false;
    if (devEmail) {
      return;
    }
    void bootstrapAuthSession(neonAuthUrl).then((outcome) => {
      if (cancelled) return;
      if (outcome.status === "authenticated" && outcome.result?.token) {
        localStorage.setItem("orbit_cloud_jwt", outcome.result.token);
        if (outcome.result.user) {
          setSessionUser(outcome.result.user);
          if (outcome.result.user.name) {
            localStorage.setItem("orbit_cloud_full_name", outcome.result.user.name);
          }
        }
        setAuthDiagnostic(null);
        setJwtToken(outcome.result.token);
        return;
      }
      if (outcome.status === "diagnostic_error") {
        setAuthDiagnostic(outcome.diagnosticMessage ?? "OAuth callback failed.");
        navigateApp("/login", true);
        setAuthState("unauthenticated");
        return;
      }
      if (!jwtToken) {
        setAuthState("unauthenticated");
      }
    });
    return () => {
      cancelled = true;
    };
  }, [neonAuthUrl, devEmail]);

  const handleNeonAuthenticated = (token: string, email?: string) => {
    localStorage.setItem("orbit_cloud_jwt", token);
    if (email) {
      setSessionUser((prev) => ({ ...(prev ?? { email }), email }));
    }
    setAuthDiagnostic(null);
    setAuthState("checking");
    setJwtToken(token);
  };

  const handleDevSignIn = (email: string) => {
    const cleaned = email.trim();
    if (!cleaned) return;
    localStorage.setItem("orbit_cloud_dev_email", cleaned);
    setSessionUser({ email: cleaned, provider: "dev_bypass" });
    setAuthDiagnostic(null);
    setAuthState("checking");
    setDevEmail(cleaned);
  };

  const handleSignOut = () => {
    portalAbortRef.current?.abort();
    summaryAbortRef.current?.abort();
    dashAbortRef.current?.abort();
    approvalsAbortRef.current?.abort();
    runsAbortRef.current?.abort();
    if (sseResyncTimerRef.current !== null) {
      window.clearTimeout(sseResyncTimerRef.current);
      sseResyncTimerRef.current = null;
    }
    if (neonAuthUrl) {
      void signOutNeon(neonAuthUrl);
    }
    localStorage.removeItem("orbit_cloud_dev_email");
    localStorage.removeItem("orbit_cloud_jwt");
    localStorage.removeItem("orbit_cloud_full_name");
    clearSwrSnapshot();
    try {
      window.sessionStorage.removeItem(RETURN_TO_STORAGE_KEY);
    } catch {
      // ignore
    }
    clearStoredHandoff();
    setDevEmail("");
    setJwtToken("");
    setSessionUser(null);
    setBootstrap(null);
    setConsoleSummary(null);
    setDashboardData(null);
    setBootstrapErrorMsg(null);
    setErrorMsg(null);
    setStatusMsg(null);
    setReconnectingState(null);
    setLocalHealth(null);
    setProfileDirty(false);
    setAuthDiagnostic(null);
    setAuthState("unauthenticated");
    navigateApp("/", true);
  };

  const applyGuardrailPreset = async (mode: string, preset: string) => {
    const capNum = Number.parseFloat(dailyCapUsd);
    if (dailyCapUsd.trim() !== "" && (!Number.isFinite(capNum) || capNum < 0)) {
      setErrorMsg("Daily Cap (USD) must be a valid non-negative number.");
      return;
    }
    const prevPreset = bootstrap?.guardrails?.pii_preset ?? "dpdp";
    const prevMode = bootstrap?.guardrails?.pii_mode ?? "enforce";
    const prevCapNano = bootstrap?.guardrails?.daily_spend_cap_nano_usd;
    const prevLoop = bootstrap?.guardrails?.enforce_loop_healing ?? true;
    await runWithLock(`guardrails-${preset}`, async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setStatusMsg(null);
      try {
        const capNano = Number.isFinite(capNum) && capNum > 0
          ? Math.floor(capNum * 1_000_000_000)
          : undefined;
        await runUndoable({
          label: `Guardrails updated (${preset.toUpperCase()} · ${mode})`,
          execute: async () => {
            const res = await cloudFetch(
              "/api/cloud/guardrails",
              {
                method: "PUT",
                body: JSON.stringify({
                  pii_mode: mode,
                  pii_preset: preset,
                  daily_spend_cap_nano_usd: capNano,
                  enforce_loop_healing: loopHealing,
                }),
              },
              idempotencyKey,
            );
            if (!res.ok) throw new Error(`Failed to update guardrails (${res.status})`);
            setStatusMsg(`Guardrails updated (${preset.toUpperCase()} · ${mode}).`);
            await loadPortal();
          },
          undo: async () => {
            const r = await cloudFetch("/api/cloud/guardrails", {
              method: "PUT",
              body: JSON.stringify({
                pii_mode: prevMode,
                pii_preset: prevPreset,
                daily_spend_cap_nano_usd: prevCapNano,
                enforce_loop_healing: prevLoop,
              }),
            });
            if (!r.ok) throw new Error(`Failed to restore guardrails (${r.status})`);
            setStatusMsg(`Guardrails restored (${prevPreset.toUpperCase()} · ${prevMode}).`);
            await loadPortal();
          },
          undoSuccessLabel: "Guardrail preset reverted.",
        });
      } catch (err) {
        const msg = err instanceof Error ? err.message : "Guardrail update failed";
        setErrorMsg(msg);
        pushToast({ title: msg, variant: "error" });
      } finally {
        setBusy(false);
      }
    });
  };

  const upsertCreatedKeyLocally = useCallback((createdKey: ApiKeyItem | undefined) => {
    if (!createdKey?.key_id) return;
    setApiKeys((prev) => [createdKey, ...prev.filter((k) => k.key_id !== createdKey.key_id)]);
    setConsoleSummary((prev) => {
      if (!prev) return prev;
      const nextKeys = [
        createdKey as ConsoleSummary["api_keys"][number],
        ...prev.api_keys.filter((k) => k.key_id !== createdKey.key_id),
      ];
      return { ...prev, api_keys: nextKeys };
    });
  }, []);

  const revokeApiKey = async (keyId: string) => {
    await runWithLock(`revoke-api-key-${keyId}`, async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setStatusMsg(null);
      try {
        const res = await cloudFetch(
          `/api/cloud/api-keys/${encodeURIComponent(keyId)}/revoke`,
          { method: "POST" },
          idempotencyKey,
        );
        if (!res.ok) throw new Error(`Failed to revoke key (${res.status})`);
        setStatusMsg("ORBIT API key revoked.");
        await Promise.all([loadPortal(), loadConsoleSummary()]);
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : "Failed to revoke API key");
      } finally {
        setBusy(false);
      }
    });
  };

  const runTestCall = async () => {
    await runWithLock("run-governed-test-call", async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setTestResult(null);
      try {
        const res = await cloudFetch("/api/cloud/test-call", { method: "POST" }, idempotencyKey);
        const data = (await res.json().catch(() => ({}))) as { ok?: boolean; latency_ms?: number; message?: string };
        if (!res.ok || !data.ok) {
          setErrorMsg(data.message ?? `Governed test call failed (HTTP ${res.status})`);
          return;
        }
        setTestResult(`Governed check passed in ${data.latency_ms ?? 0}ms`);
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : "Governed test call failed");
      } finally {
        setBusy(false);
      }
    });
  };

  const startRazorpayCheckout = async (packId: "starter_2k" | "growth_8k" | "scale_40k") => {
    await runWithLock(`checkout-rzp-${packId}`, async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setCheckoutMsg(null);
      try {
        const orderRes = await cloudFetch(
          "/api/cloud/checkout/razorpay/order",
          {
            method: "POST",
            body: JSON.stringify({ pack_id: packId }),
          },
          idempotencyKey,
        );
        const order = (await orderRes.json().catch(() => ({}))) as {
          key_id?: string;
          order_id?: string;
          amount?: number;
          currency?: string;
          message?: string;
        };
        if (!orderRes.ok || !order.order_id || !order.key_id) {
          throw new Error(order.message ?? `Order creation failed (${orderRes.status})`);
        }
        await loadRazorpayCheckoutScript();
        if (!window.Razorpay) {
          throw new Error("Razorpay Checkout unavailable");
        }
        const rzp = new window.Razorpay({
          key: order.key_id,
          amount: order.amount,
          currency: order.currency ?? "INR",
          name: "ORBIT Cloud",
          description: `Prepaid Execution Credits (${packId})`,
          order_id: order.order_id,
          prefill: {
            email: bootstrap?.profile?.billing?.billing_email || bootstrap?.email || "",
            contact: bootstrap?.profile?.billing?.phone || undefined,
          },
          handler: async (resp: Record<string, string>) => {
            const vRes = await cloudFetch("/api/cloud/checkout/razorpay/verify", {
              method: "POST",
              body: JSON.stringify(resp),
            });
            if (vRes.ok) {
              setCheckoutMsg("Payment verified. Credits & Rule 46 invoice finalize via webhook.");
              await loadPortal();
            } else {
              setErrorMsg("Signature verification failed. Contact support if debited.");
            }
          },
        });
        rzp.open();
      } catch (e) {
        setErrorMsg(e instanceof Error ? e.message : "Razorpay checkout failed");
      } finally {
        setBusy(false);
      }
    });
  };

  const startDodoCheckout = async (packId: "starter_25" | "growth_100" | "scale_500") => {
    await runWithLock(`checkout-dodo-${packId}`, async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setCheckoutMsg(null);
      try {
        const res = await cloudFetch(
          "/api/cloud/checkout/dodo/session",
          {
            method: "POST",
            body: JSON.stringify({ pack_id: packId }),
          },
          idempotencyKey,
        );
        const data = (await res.json().catch(() => ({}))) as {
          checkout_url?: string;
          message?: string;
        };
        if (!res.ok || !data.checkout_url) {
          throw new Error(data.message ?? `Dodo checkout failed (${res.status})`);
        }
        window.location.href = data.checkout_url;
      } catch (e) {
        setErrorMsg(e instanceof Error ? e.message : "Dodo checkout failed");
      } finally {
        setBusy(false);
      }
    });
  };

  const openSampleKycInvoice = () => {
    setSelectedInvoice({
      invoice_id: "sample-kyc",
      invoice_number: "ORB/26-27/0001",
      fy_code: "26-27",
      sequence_no: 1,
      tenant_id: bootstrap?.tenant_id ?? "u_sample_tenant",
      external_ref: "rzp:pay_SAMPLEKYC001",
      provider: "razorpay",
      external_payment_id: "pay_SAMPLEKYC001",
      document_kind: "bill_of_supply",
      tax_mode: "unregistered_bill_of_supply",
      currency: "INR",
      taxable_minor_units: 200_000,
      cgst_minor_units: 0,
      sgst_minor_units: 0,
      igst_minor_units: 0,
      total_minor_units: 200_000,
      credited_nano_usd: 23_529_411_764,
      sac_code: "998315",
      reverse_charge: false,
      place_of_supply: bootstrap?.profile?.billing?.state_code || "21",
      supplier_snapshot_json: {
        legal_name: "ORBIT Systems",
        address: "Bhubaneswar, Odisha 751001, India",
        state_name: "Odisha",
        state_code: "21",
        gst_registered: false,
      },
      buyer_snapshot_json: {
        legal_name:
          bootstrap?.profile?.billing?.legal_entity_name ||
          bootstrap?.profile?.organization_name ||
          bootstrap?.email ||
          "Sample Customer",
        billing_email:
          bootstrap?.profile?.billing?.billing_email || bootstrap?.email || "customer@example.com",
        country_code: bootstrap?.profile?.billing?.country_code || "IN",
        state_code: bootstrap?.profile?.billing?.state_code || "21",
        billing_address: bootstrap?.profile?.billing?.billing_address || "India",
        gstin: bootstrap?.profile?.billing?.gstin || null,
      },
      line_description: "ORBIT Cloud Prepaid Execution Credits — Starter ₹2,000 Pack",
      issued_at: new Date().toISOString(),
    });
  };

  const downloadPrivacyExport = () =>
    runWithLock("privacy-export", async () => {
      setBusy(true);
      setErrorMsg(null);
      setPrivacyMsg(null);
      setStatusMsg(null);
      try {
        const res = await cloudFetch("/api/cloud/privacy/export", { method: "GET" });
        if (!res.ok) throw new Error(`Export failed (${res.status})`);
        const data = (await res.json()) as { export_sha256?: string };
        const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = `orbit-dpdp-export-${bootstrap?.tenant_id ?? "workspace"}.json`;
        a.click();
        URL.revokeObjectURL(url);
        const msg = `Downloaded DPDP export (SHA-256: ${data.export_sha256?.slice(0, 16) ?? ""}...)`;
        setPrivacyMsg(msg);
        setStatusMsg(msg);
      } catch (e) {
        setErrorMsg(e instanceof Error ? e.message : "Export failed");
      } finally {
        setBusy(false);
      }
    });

  const handleWithdrawConsent = () =>
    runWithLock("privacy-withdraw-consent", async ({ idempotencyKey }) => {
      if (!window.confirm("Withdraw DPDP consent? This suspends agent execution and revokes active API keys while keeping read/export access.")) {
        return;
      }
      setBusy(true);
      setErrorMsg(null);
      setPrivacyMsg(null);
      setStatusMsg(null);
      try {
        const res = await cloudFetch("/api/cloud/privacy/withdraw-consent", {
          method: "POST",
          headers: { "Idempotency-Key": idempotencyKey },
          body: JSON.stringify({ reason: "Self-serve DPDP consent withdrawal" }),
        });
        const data = (await res.json().catch(() => ({}))) as { withdrawn_at?: string; message?: string };
        if (!res.ok) throw new Error(data.message ?? `Withdrawal failed (${res.status})`);
        const msg = `Consent withdrawn at ${data.withdrawn_at ?? "now"}. Execution suspended & API keys revoked.`;
        setPrivacyMsg(msg);
        setStatusMsg(msg);
        await loadPortal();
      } catch (e) {
        setErrorMsg(e instanceof Error ? e.message : "Withdrawal failed");
      } finally {
        setBusy(false);
      }
    });

  const handleDeleteWorkspace = (e: React.FormEvent) => {
    e.preventDefault();
    return runWithLock("privacy-delete-workspace", async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setPrivacyMsg(null);
      setStatusMsg(null);
      try {
        const res = await cloudFetch("/api/cloud/privacy/delete-workspace", {
          method: "POST",
          headers: { "Idempotency-Key": idempotencyKey },
          body: JSON.stringify({
            confirmation: deleteConfirmInput.trim(),
            reason: "Self-serve DPDP workspace deletion",
          }),
        });
        const data = (await res.json().catch(() => ({}))) as {
          scheduled_purge_at?: string;
          message?: string;
        };
        if (!res.ok) throw new Error(data.message ?? `Deletion failed (${res.status})`);
        const msg = `BYOK keys shredded, API keys revoked. Scheduled purge: ${data.scheduled_purge_at ?? "30 days"}.`;
        setPrivacyMsg(msg);
        setStatusMsg(msg);
        setDeleteConfirmInput("");
        await loadPortal();
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : "Deletion failed");
      } finally {
        setBusy(false);
      }
    });
  };

  const sendTeamInvite = (e: React.FormEvent) => {
    e.preventDefault();
    return runWithLock("team-invite", async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setTeamMsg(null);
      setStatusMsg(null);
      setLatestInviteUrl(null);
      try {
        const res = await cloudFetch("/api/cloud/team/invites", {
          method: "POST",
          headers: { "Idempotency-Key": idempotencyKey },
          body: JSON.stringify({ email: inviteEmail.trim(), role: inviteRole }),
        });
        const data = (await res.json().catch(() => ({}))) as { invite_url?: string; message?: string };
        if (!res.ok) throw new Error(data.message ?? `Invite failed (${res.status})`);
        setLatestInviteUrl(data.invite_url ?? null);
        setInviteEmail("");
        setTeamMsg("Team invite created.");
        setStatusMsg("Team invite created.");
        await loadPortal();
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : "Invite failed");
      } finally {
        setBusy(false);
      }
    });
  };

  const revokeInvite = (inviteId: string) =>
    runWithLock(`revoke-invite-${inviteId}`, async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setStatusMsg(null);
      try {
        const res = await cloudFetch(`/api/cloud/team/invites/${encodeURIComponent(inviteId)}/revoke`, {
          method: "POST",
          headers: { "Idempotency-Key": idempotencyKey },
        });
        if (!res.ok) {
          const err = (await res.json().catch(() => ({}))) as { message?: string };
          throw new Error(err.message ?? `Revoke failed (${res.status})`);
        }
        setStatusMsg("Team invite revoked.");
        await loadPortal();
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : "Revoke failed");
      } finally {
        setBusy(false);
      }
    });

  const removeMember = (memberId: string) =>
    runWithLock(`remove-member-${memberId}`, async ({ idempotencyKey }) => {
      setBusy(true);
      setErrorMsg(null);
      setStatusMsg(null);
      try {
        const res = await cloudFetch(`/api/cloud/team/members/${encodeURIComponent(memberId)}`, {
          method: "DELETE",
          headers: { "Idempotency-Key": idempotencyKey },
        });
        if (!res.ok) {
          const err = (await res.json().catch(() => ({}))) as { message?: string };
          throw new Error(err.message ?? `Remove failed (${res.status})`);
        }
        setStatusMsg("Team member removed.");
        await loadPortal();
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : "Remove failed");
      } finally {
        setBusy(false);
      }
    });

  const isPublicInstantRoute =
    currentSubPath === "/" ||
    currentSubPath === "" ||
    currentSubPath.startsWith("/docs") ||
    currentSubPath.startsWith("/use-cases") ||
    currentSubPath.startsWith("/login");

  // Cache ONLY safe non-secret shell metadata in sessionStorage for instant frame-1 reloads
  useEffect(() => {
    if (!bootstrap) return;
    writeSafeShellMeta({
      workspaceName: bootstrap.profile?.workspace_name || "ORBIT Workspace",
      userName: bootstrap.profile?.display_name || sessionUser?.name || "",
      userEmail: bootstrap.email || sessionUser?.email || "",
      avatarUrl: bootstrap.profile?.avatar_url || sessionUser?.image || null,
      balanceDisplay:
        typeof bootstrap.credits?.balance_nano_usd === "number"
          ? formatMoney(bootstrap.credits.balance_nano_usd, unit, 92.83)
          : "",
      lastActiveNav: accountNav,
    });
  }, [bootstrap, sessionUser, accountNav, unit]);

  // Never block public routes (/app/, /app/docs, /app/use-cases, /app/login) behind the preloader
  if (authState === "checking" && !bootstrap && !isPublicInstantRoute) {
    const cachedMeta = readSafeShellMeta();
    if (cachedMeta) {
      return (
        <AccountLayout
          activeNav={(cachedMeta.lastActiveNav as AccountNavKey) || "dashboard"}
          onSelectNav={() => {}}
          onGoHome={() => navigateApp("/")}
          onSignOut={() => void handleSignOut()}
          fullName={cachedMeta.userName}
          email={cachedMeta.userEmail}
          avatarUrl={cachedMeta.avatarUrl}
          accountType="individual"
          workspaceName={cachedMeta.workspaceName}
          tenantId=""
          memberCount={1}
          workspaces={[]}
          activeWorkspaceId=""
          onSwitchWorkspace={() => {}}
          balanceLabel={cachedMeta.balanceDisplay || undefined}
        >
          <SectionSkeleton />
        </AccountLayout>
      );
    }
    return <OrbitSolarPreloader />;
  }

  if (authState === "bootstrap_error" && (jwtToken || devEmail) && !bootstrap) {
    return (
      <div style={{ minHeight: "100svh", background: "var(--bg-paper)", color: "var(--ink-primary)", padding: 24, display: "grid", placeItems: "center" }}>
        <div style={{ maxWidth: 520, width: "100%", display: "grid", gap: 16 }} className="console-surface">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
            <strong style={{ fontSize: 13, color: "var(--ink-secondary)" }}>{sessionUser?.email || devEmail || "Signed-in User"}</strong>
            <button type="button" className="btn btn-sm" onClick={handleSignOut}>
              Sign Out
            </button>
          </div>
          <div>
            <h1 style={{ margin: "0 0 6px", fontSize: 20, fontWeight: 700 }}>
              Workspace Connection Issue
            </h1>
            <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-secondary)" }}>
              You are signed in, but ORBIT Cloud could not reach your workspace backend. Retrying automatically in {coldRetrySecs}s…
            </p>
          </div>
          <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
            <span className="pill pill-ok">
              Auth Session: Connected ({sessionUser?.email || devEmail || "Verified"})
            </span>
            <span className={`pill ${localHealth?.bffReachable ? "pill-ok" : "pill-err"}`}>
              Cloud BFF (8787): {localHealth ? (localHealth.bffReachable ? "Online" : "Unreachable") : "Checking..."}
            </span>
            <span className={`pill ${localHealth?.kernelReachable ? "pill-ok" : "pill-err"}`}>
              ORBIT Kernel (8080): {localHealth ? (localHealth.kernelReachable ? "Online" : "Unreachable") : "Checking..."}
            </span>
          </div>
          <div role="alert" className="console-banner-err">
            {bootstrapErrorMsg || errorMsg || "Bootstrap request failed."}
          </div>
          <div style={{ display: "flex", gap: 10 }}>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy}
              onClick={() => {
                cloudApi.circuitBreaker.reset();
                setColdRetrySecs(6);
                void loadPortal();
              }}
            >
              {busy ? "Retrying..." : "Retry Now"}
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (!jwtToken && !devEmail) {
    if (currentSubPath.startsWith("/use-cases")) {
      return (
        <Suspense fallback={ROUTE_FALLBACK}>
          <UseCasesView
            siteBaseUrl={SITE_BASE}
            isAuthenticated={false}
            onGoHome={() => navigateApp("/")}
            onOpenDocs={() => navigateApp("/docs")}
            onOpenDashboard={() => navigateApp("/login")}
          />
        </Suspense>
      );
    }
    if (currentSubPath.startsWith("/docs")) {
      return (
        <Suspense fallback={ROUTE_FALLBACK}>
          <OrbitCloudDocs
            siteBaseUrl={SITE_BASE}
            onBackHome={() => navigateApp("/")}
            onOpenAuth={() => navigateApp("/login")}
          />
        </Suspense>
      );
    }
    if (
      currentSubPath.startsWith("/login") ||
      isProtectedSubPath(currentSubPath) ||
      currentSubPath.startsWith("/onboarding")
    ) {
      return (
        <Suspense fallback={ROUTE_FALLBACK}>
          <OrbitAuthPage
            neonAuthUrl={neonAuthUrl || "/api/neon-auth"}
            siteBaseUrl={SITE_BASE}
            signupConsent={signupConsent}
            initialDiagnostic={authDiagnostic}
            onConsentChange={setSignupConsent}
            onAuthenticated={handleNeonAuthenticated}
            onDevSignIn={handleDevSignIn}
            onBack={() => navigateApp("/")}
          />
        </Suspense>
      );
    }
    return (
      <Suspense fallback={ROUTE_FALLBACK}>
        <OrbitCloudLanding
          siteBaseUrl={SITE_BASE}
          onOpenAuth={() => navigateApp("/login")}
          onOpenDocs={() => navigateApp("/docs")}
        />
      </Suspense>
    );
  }

  const fullNameResolved =
    bootstrap?.profile?.display_name ||
    sessionUser?.name ||
    localStorage.getItem("orbit_cloud_full_name") ||
    bootstrap?.profile?.workspace_name ||
    "";

  if (currentSubPath === "/" || currentSubPath === "") {
    return (
      <Suspense fallback={ROUTE_FALLBACK}>
        <OrbitCloudLanding
          siteBaseUrl={SITE_BASE}
          isAuthenticated={authState === "authenticated"}
          needsOnboarding={authState === "needs_onboarding"}
          userFullName={fullNameResolved}
          userEmail={bootstrap?.email || sessionUser?.email || devEmail || ""}
          userAvatarUrl={bootstrap?.profile?.avatar_url || sessionUser?.image || null}
          onOpenAuth={() => navigateApp("/login")}
          onOpenDashboard={() => navigateApp("/dashboard")}
          onOpenProfile={() => navigateApp("/profile")}
          onOpenOnboarding={() => navigateApp("/onboarding")}
          onOpenDocs={() => navigateApp("/docs")}
        />
      </Suspense>
    );
  }

  if (currentSubPath.startsWith("/docs")) {
    return (
      <Suspense fallback={ROUTE_FALLBACK}>
        <OrbitCloudDocs
          siteBaseUrl={SITE_BASE}
          isAuthenticated={authState === "authenticated"}
          needsOnboarding={authState === "needs_onboarding"}
          onBackHome={() => navigateApp("/")}
          onOpenAuth={() =>
            navigateApp(authState === "needs_onboarding" ? "/onboarding" : "/dashboard")
          }
        />
      </Suspense>
    );
  }

  if (currentSubPath.startsWith("/use-cases")) {
    return (
      <UseCasesView
        siteBaseUrl={SITE_BASE}
        isAuthenticated={authState === "authenticated"}
        onGoHome={() => navigateApp("/")}
        onOpenDocs={() => navigateApp("/docs")}
        onOpenDashboard={() =>
          navigateApp(authState === "needs_onboarding" ? "/onboarding" : "/dashboard")
        }
      />
    );
  }

  if (bootstrap && !bootstrap.onboarding_completed) {
    return (
      <OnboardingProfile
        email={bootstrap.email}
        initialFullName={
          bootstrap.profile?.display_name ??
          sessionUser?.name ??
          localStorage.getItem("orbit_cloud_full_name") ??
          ""
        }
        initialAccountType={handoff?.workspace === "organization" ? "organization" : "individual"}
        siteBaseUrl={SITE_BASE}
        upsertProfile={(p) => cloudApi.upsertProfile(p)}
        onCompleted={() => {
          void loadPortal();
        }}
        onSignOut={handleSignOut}
      />
    );
  }

  const apiUrl = `${bootstrap?.orbit_api_base_url ?? "https://api.orbit.dev"}/v1`;
  const sampleKey = "orb_live_your_generated_key";
  const snippet =
    sdkTab === "python"
      ? `from openai import OpenAI\n\nclient = OpenAI(\n    base_url="${apiUrl}",\n    api_key="${sampleKey}",\n)`
      : sdkTab === "typescript"
        ? `import OpenAI from "openai";\n\nconst client = new OpenAI({\n  baseURL: "${apiUrl}",\n  apiKey: "${sampleKey}",\n});`
        : `curl ${apiUrl}/chat/completions \\\n  -H "Authorization: Bearer ${sampleKey}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"Hello"}]}'`;

  const handleAccountNav = (key: AccountNavKey) => {
    requestNavigateApp(`/${key}`);
  };

  const notifPrefs: NotificationPreferences = optimisticNotifPrefs ??
    bootstrap?.profile?.notification_preferences ?? {
      low_balance_alerts: true,
      billing_receipts: true,
      security_key_alerts: true,
      weekly_usage_digest: false,
    };

  const toggleNotifPref = (field: keyof NotificationPreferences) =>
    runWithLock(`notif-${field}`, async ({ idempotencyKey }) => {
      const prev = { ...notifPrefs };
      const next: NotificationPreferences = { ...notifPrefs, [field]: !notifPrefs[field] };
      setOptimisticNotifPrefs(next);
      setNotifBusy(true);
      setNotifMsg(null);
      setNotifIsErr(false);
      try {
        await runUndoable({
          label: "Notification preferences saved",
          execute: async () => {
            await cloudApi.upsertProfile({ notification_preferences: next }, idempotencyKey);
            setNotifIsErr(false);
            setNotifMsg("Notification preferences saved.");
            await loadPortal();
            setOptimisticNotifPrefs(null);
          },
          undo: async () => {
            setOptimisticNotifPrefs(prev);
            await cloudApi.upsertProfile({ notification_preferences: prev });
            setNotifIsErr(false);
            setNotifMsg("Notification preference reverted.");
            await loadPortal();
            setOptimisticNotifPrefs(null);
          },
          undoSuccessLabel: "Notification preference reverted.",
        });
      } catch (err) {
        setOptimisticNotifPrefs(prev);
        const msg = err instanceof Error ? err.message : "Failed to save notification preference";
        setNotifIsErr(true);
        setNotifMsg(msg);
        pushToast({ title: msg, variant: "error" });
      } finally {
        setNotifBusy(false);
      }
    });

  return (
    <>
      <AccountLayout
        activeNav={accountNav}
        onSelectNav={handleAccountNav}
        onGoHome={() => requestNavigateApp("/")}
        onSignOut={handleSignOut}
        fullName={fullNameResolved}
        email={bootstrap?.email ?? sessionUser?.email ?? devEmail ?? ""}
        avatarUrl={bootstrap?.profile?.avatar_url || sessionUser?.image || null}
        accountType={bootstrap?.profile?.account_type ?? "individual"}
        workspaceName={bootstrap?.profile?.workspace_name ?? "My Workspace"}
        organizationName={bootstrap?.profile?.organization_name}
        tenantId={bootstrap?.tenant_id ?? ""}
        memberCount={Math.max(1, members.length)}
        pendingApprovalsCount={
          (approvalsData?.outcome_unknown_effects?.length ?? 0) +
          (approvalsData?.pending_plans?.length ?? 0) +
          (approvalsData?.quarantined_tools?.length ?? 0)
        }
        streamConnected={cloudStreamStatus === "connected"}
        workspaces={workspaces}
        activeWorkspaceId={activeWorkspace || bootstrap?.tenant_id || ""}
        onSwitchWorkspace={(tid) => setActiveWorkspace(tid)}
        balanceLabel={formatMoney(bootstrap?.credits?.balance_nano_usd ?? 0, unit, 92.83)}
        advancedMode={advancedMode}
        onToggleAdvancedMode={() => setAdvancedMode((v) => !v)}
        reconnectingBanner={
          reconnectingState
            ? {
                retryInSecs: reconnectingState.retryInSecs,
                onRetryNow: () => {
                  cloudApi.circuitBreaker.reset();
                  void loadPortal();
                },
              }
            : null
        }
        searchWorkspaceItems={[
          ...(consoleSummary?.projects ?? []).map((p) => ({
            id: p.project_id,
            label: p.name,
            sub: p.slug,
            kind: "project" as const,
            onSelect: () => handleAccountNav("projects"),
          })),
          ...(consoleSummary?.provider_keys ?? []).map((k) => ({
            id: k.key_id,
            label: k.name,
            sub: `${k.provider} · ${k.key_hint}`,
            kind: "provider-key" as const,
            onSelect: () => handleAccountNav("provider-keys"),
          })),
          ...(consoleSummary?.api_keys ?? [])
            .filter((k) => !k.revoked_at)
            .map((k) => ({
              id: k.key_id,
              label: k.name,
              sub: k.masked_key || k.key_prefix,
              kind: "api-key" as const,
              onSelect: () => handleAccountNav("api-keys"),
            })),
        ]}
      >
        {errorMsg ? (
          <div role="alert" className="console-banner-err" style={{ marginBottom: 16 }}>
            {errorMsg}
          </div>
        ) : null}
        {statusMsg ? (
          <div aria-live="polite" className="console-banner-ok" style={{ marginBottom: 16 }}>
            {statusMsg}
          </div>
        ) : null}
        <Suspense fallback={<SectionSkeleton />}>
        {accountNav === "profile" && bootstrap && (
          <ProfileSettingsView
            onDirtyChange={setProfileDirty}
            initial={{
              tenant_id: bootstrap.tenant_id,
              email: bootstrap.email,
              auth_provider: sessionUser?.provider,
              avatar_url: bootstrap.profile?.avatar_url || sessionUser?.image || null,
              member_count: Math.max(1, members.length),
              full_name: fullNameResolved,
              account_type: bootstrap.profile?.account_type ?? "individual",
              workspace_name: bootstrap.profile?.workspace_name ?? "",
              workspace_slug: bootstrap.profile?.workspace_slug ?? "",
              organization_name: bootstrap.profile?.organization_name ?? "",
              role_title: bootstrap.profile?.role_title ?? "founder",
              team_size: bootstrap.profile?.team_size ?? "2-10",
              compliance_preset: bootstrap.profile?.compliance_preset ?? "dpdp",
              country_code: bootstrap.profile?.billing?.country_code ?? "IN",
              state_code: bootstrap.profile?.billing?.state_code ?? "",
              legal_entity_name: bootstrap.profile?.billing?.legal_entity_name ?? "",
              gstin: bootstrap.profile?.billing?.gstin ?? "",
              billing_email: bootstrap.profile?.billing?.billing_email ?? bootstrap.email,
              phone: bootstrap.profile?.billing?.phone ?? "",
              billing_address: bootstrap.profile?.billing?.billing_address ?? "",
              consent_version: bootstrap.profile?.consent?.consent_version,
              consented_at: bootstrap.profile?.consent?.consented_at,
            }}
            piiShieldEnabled={(bootstrap.guardrails?.pii_mode ?? "off") !== "off"}
            upsertProfile={(p) => cloudApi.upsertProfile(p)}
            onSaved={() => {
              void loadPortal();
            }}
            onSignOut={handleSignOut}
            onOpenPrivacy={() => handleAccountNav("privacy")}
          />
        )}

        {accountNav === "general" && bootstrap && (
          <div style={{ display: "grid", gap: 20 }}>
            <div>
              <div className="acct-eyebrow">WORKSPACE</div>
              <h1 className="acct-display-title">GENERAL</h1>
              <p className="acct-subtitle">
                Workspace metadata, tenant boundary, compliance preset, and workspace switcher.
              </p>
            </div>
            <section className="acct-card">
              <div className="acct-card-header">
                <h2 className="acct-card-title">WORKSPACE METADATA</h2>
                <button
                  type="button"
                  className="acct-hairline-btn"
                  onClick={() => handleAccountNav("profile")}
                >
                  EDIT IN PROFILE
                </button>
              </div>
              <div className="acct-kv-list">
                <div className="acct-kv-row">
                  <div className="acct-kv-label">WORKSPACE NAME</div>
                  <div className="acct-kv-value">{bootstrap.profile?.workspace_name || "Personal Workspace"}</div>
                </div>
                <div className="acct-kv-row">
                  <div className="acct-kv-label">WORKSPACE SLUG</div>
                  <div className="acct-kv-value mono">{bootstrap.profile?.workspace_slug || "—"}</div>
                </div>
                <div className="acct-kv-row">
                  <div className="acct-kv-label">TENANT BOUNDARY</div>
                  <div className="acct-kv-value mono">{bootstrap.tenant_id}</div>
                </div>
                <div className="acct-kv-row">
                  <div className="acct-kv-label">ACCOUNT TYPE</div>
                  <div className="acct-kv-value" style={{ textTransform: "capitalize" }}>
                    {bootstrap.profile?.account_type ?? "individual"}
                  </div>
                </div>
                <div className="acct-kv-row">
                  <div className="acct-kv-label">COMPLIANCE PRESET</div>
                  <div className="acct-kv-value mono">{bootstrap.profile?.compliance_preset ?? "dpdp"}</div>
                </div>
              </div>
            </section>
            {workspaces.length > 0 && (
              <section className="acct-card">
                <div className="acct-card-header">
                  <h2 className="acct-card-title">WORKSPACE SWITCHER ({workspaces.length})</h2>
                </div>
                <div style={{ display: "grid", gap: 8 }}>
                  {workspaces.map((ws) => (
                    <div
                      key={ws.tenant_id}
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        padding: "8px 0",
                        borderBottom: "1px solid var(--border-hairline)",
                      }}
                    >
                      <span className="mono" style={{ fontSize: 13 }}>
                        {ws.tenant_id} · {ws.role}{ws.is_personal ? " (personal)" : ""}
                      </span>
                      <button
                        type="button"
                        className="acct-hairline-btn"
                        disabled={ws.tenant_id === activeWorkspace}
                        onClick={() => {
                          setActiveWorkspace(ws.tenant_id);
                          void loadPortal();
                        }}
                      >
                        {ws.tenant_id === activeWorkspace ? "ACTIVE" : "SWITCH"}
                      </button>
                    </div>
                  ))}
                </div>
              </section>
            )}
          </div>
        )}

        {accountNav === "security" && bootstrap && (
          <div style={{ display: "grid", gap: 20 }}>
            <div>
              <div className="acct-eyebrow">YOUR ACCOUNT</div>
              <h1 className="acct-display-title">SECURITY</h1>
              <p className="acct-subtitle">
                Authentication provider, active tenant boundary, and API key access.
              </p>
            </div>
            <section className="acct-card">
              <div className="acct-card-header">
                <h2 className="acct-card-title">SESSION &amp; AUTHENTICATION</h2>
                <button type="button" className="acct-hairline-btn" onClick={() => setShowSignOutConfirm(true)}>
                  SIGN OUT
                </button>
              </div>
              <div className="acct-kv-list">
                <div className="acct-kv-row">
                  <div className="acct-kv-label">IDENTITY</div>
                  <div className="acct-kv-value">{bootstrap.email}</div>
                </div>
                <div className="acct-kv-row">
                  <div className="acct-kv-label">AUTH PROVIDER</div>
                  <div className="acct-kv-value">{sessionUser?.provider || "Neon Auth (Ed25519 JWT)"}</div>
                </div>
                <div className="acct-kv-row">
                  <div className="acct-kv-label">TENANT BOUNDARY</div>
                  <div className="acct-kv-value mono">{bootstrap.tenant_id}</div>
                </div>
                <div className="acct-kv-row">
                  <div className="acct-kv-label">ACTIVE API KEYS</div>
                  <div className="acct-kv-value">
                    <div style={{ display: "flex", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
                      <span className="mono">{apiKeys.filter((k) => !k.revoked_at).length} active orb_... key(s)</span>
                      <button
                        type="button"
                        className="acct-hairline-btn"
                        onClick={() => handleAccountNav("api-keys")}
                      >
                        MANAGE ORBIT API KEYS
                      </button>
                    </div>
                  </div>
                </div>
                <div className="acct-kv-row">
                  <div className="acct-kv-label">AUDIT TRAIL</div>
                  <div className="acct-kv-value">
                    <button
                      type="button"
                      className="acct-hairline-btn"
                      style={{ width: "fit-content" }}
                      onClick={() => handleAccountNav("privacy")}
                    >
                      EXPORT TAMPER-EVIDENT JSONL IN PRIVACY &amp; DPDP
                    </button>
                  </div>
                </div>
              </div>
            </section>
            <TwoFactorCard
              twoFactorEnabled={Boolean((sessionUser as { twoFactorEnabled?: boolean } | null)?.twoFactorEnabled)}
              onRefreshSession={() => loadPortal()}
            />
          </div>
        )}

        {accountNav === "runs" && (
          <LiveRunsView
            workflows={workflowsData}
            loading={workflowsLoading}
            error={workflowsError}
            streamStatus={cloudStreamStatus}
            onRefresh={() => void loadWorkflows()}
            onLoadEvents={async (executionId) => {
              const res = await cloudApi.getExecutionEvents<{ events?: ExecutionEventItem[] }>(
                executionId,
              );
              return res.events ?? [];
            }}
            onSteerTask={async (taskId, message) => {
              await cloudApi.steerTask(taskId, { message, persistent: true });
              await loadWorkflows();
            }}
            onReplayExecution={async (executionId) => {
              await cloudApi.replayExecution(executionId);
              await loadWorkflows();
            }}
            onCancelTask={async (taskId) => {
              await cloudApi.cancelTask(taskId);
              await loadWorkflows();
            }}
            onOpenConnect={() => handleAccountNav("mcp")}
            gatewayRunsPanel={
              <GatewayHandoffRunsPanel
                runs={gatewayRunsData}
                projects={consoleSummary?.projects ?? []}
                loading={gatewayRunsLoading}
                error={gatewayRunsError}
                selectedProjectId={gatewayRunsProjectFilter}
                onProjectFilterChange={(pid) => {
                  setGatewayRunsProjectFilter(pid);
                  void loadGatewayRuns(pid);
                }}
                onRefresh={() => void loadGatewayRuns(gatewayRunsProjectFilter)}
              />
            }
          />
        )}

        {accountNav === "approvals" && (
          <ApprovalsView
            data={approvalsData}
            loading={approvalsLoading}
            error={approvalsError}
            onRefresh={() => void loadApprovals()}
            onResolveEffect={async (effectId, resolvedStatus) => {
              await cloudApi.resolveEffect(effectId, {
                source: "human_operator",
                resolved_status: resolvedStatus,
              });
              await loadApprovals();
            }}
            onApprovePlan={async (planId, approved) => {
              await cloudApi.approvePlan(planId, { approved });
              await loadApprovals();
            }}
            onApproveToolPin={async (toolId, pinnedDefinitionDigest) => {
              await cloudApi.approveToolPin(toolId, pinnedDefinitionDigest);
              await loadApprovals();
            }}
            onOpenRuns={() => handleAccountNav("runs")}
            onOpenGuardrails={() => handleAccountNav("guardrails")}
          />
        )}

        {accountNav === "notifications" && bootstrap && (
          <div style={{ display: "grid", gap: 20 }}>
            <div>
              <div className="acct-eyebrow">YOUR ACCOUNT</div>
              <h1 className="acct-display-title">NOTIFICATIONS</h1>
              <p className="acct-subtitle">
                Delivered to {bootstrap.profile?.billing?.billing_email || bootstrap.email}.
              </p>
            </div>
            <div aria-live="polite">
              {notifMsg ? (
                <div
                  role={notifIsErr ? "alert" : undefined}
                  className={notifIsErr ? "console-banner-err" : "console-banner-ok"}
                >
                  {notifMsg}
                </div>
              ) : null}
            </div>
            <section className="acct-card">
              <div className="acct-card-header">
                <h2 className="acct-card-title">EMAIL &amp; SECURITY ALERTS</h2>
                <button
                  type="button"
                  className="acct-hairline-btn"
                  onClick={() => handleAccountNav("profile")}
                >
                  EDIT BILLING EMAIL
                </button>
              </div>
              <div className="acct-kv-list">
                {(
                  [
                    ["low_balance_alerts", "Low-balance alerts", "Warn when prepaid balance drops below $5.00 USD."],
                    ["billing_receipts", "Payment & GST receipts", "Send tax invoices and top-up confirmations."],
                    ["security_key_alerts", "API key & BYOK security alerts", "Notify on new orb_... minting or BYOK key updates."],
                    ["weekly_usage_digest", "Weekly usage digest", "Summary of ORBIT Coins, provider spend, and recoveries."],
                  ] as const
                ).map(([field, title, desc]) => {
                  const checked = notifPrefs[field];
                  return (
                    <div
                      key={field}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 16,
                        padding: "16px 22px",
                        borderBottom: "1px solid var(--border-hairline)",
                      }}
                    >
                      <div>
                        <div style={{ fontSize: 14, fontWeight: 600, color: "var(--ink-primary)" }}>{title}</div>
                        <div style={{ fontSize: 13, color: "var(--ink-muted)", marginTop: 2 }}>{desc}</div>
                      </div>
                      <button
                        type="button"
                        role="switch"
                        aria-checked={checked}
                        aria-label={title}
                        disabled={notifBusy}
                        onClick={() => void toggleNotifPref(field)}
                        style={{
                          position: "relative",
                          width: 44,
                          height: 24,
                          borderRadius: 999,
                          border: checked ? "1px solid var(--ink-primary)" : "1px solid var(--border-strong)",
                          background: checked ? "var(--ink-primary)" : "var(--bg-elevated)",
                          cursor: notifBusy ? "wait" : "pointer",
                          padding: 0,
                          flexShrink: 0,
                        }}
                      >
                        <span
                          aria-hidden="true"
                          style={{
                            position: "absolute",
                            top: 3,
                            left: checked ? 23 : 3,
                            width: 16,
                            height: 16,
                            borderRadius: "50%",
                            background: checked ? "var(--bg-inset)" : "var(--ink-muted)",
                            transition: "left 160ms ease",
                          }}
                        />
                      </button>
                    </div>
                  );
                })}
              </div>
            </section>
          </div>
        )}

        {accountNav === "privacy" && bootstrap && (
          <div style={{ display: "grid", gap: 20 }}>
            <div>
              <div className="acct-eyebrow">YOUR ACCOUNT</div>
              <h1 className="acct-display-title">PRIVACY &amp; DPDP</h1>
              <p className="acct-subtitle">
                Export your workspace data, withdraw processing consent, or permanently delete your tenant.
              </p>
            </div>
            {privacyMsg ? <div className="console-banner-ok">{privacyMsg}</div> : null}
            <section className="acct-card">
              <div className="acct-card-header">
                <h2 className="acct-card-title">DATA RIGHTS &amp; EXPORT</h2>
              </div>
              <div style={{ padding: "18px 22px", display: "flex", gap: 10, flexWrap: "wrap" }}>
                <button
                  type="button"
                  className="acct-hairline-btn"
                  onClick={() => void downloadPrivacyExport()}
                  disabled={busy}
                >
                  DOWNLOAD MY DATA (JSON)
                </button>
                <button
                  type="button"
                  className="acct-hairline-btn"
                  onClick={() => void handleWithdrawConsent()}
                  disabled={busy}
                >
                  WITHDRAW DPDP CONSENT
                </button>
              </div>
            </section>

            <section className="acct-card" aria-label="Tamper-Evident Audit Log">
              <div className="acct-card-header">
                <h2 className="acct-card-title">TAMPER-EVIDENT AUDIT LOG</h2>
              </div>
              <div style={{ padding: "18px 22px", display: "grid", gap: 14 }}>
                <div style={{ display: "flex", gap: 10, alignItems: "center", flexWrap: "wrap" }}>
                  <select
                    aria-label="Audit log time range"
                    className="acct-input"
                    style={{ maxWidth: 240 }}
                    value={auditRange}
                    onChange={(e) => setAuditRange(e.target.value as "24h" | "7d" | "30d" | "all")}
                  >
                    <option value="24h">Last 24 hours</option>
                    <option value="7d">Last 7 days</option>
                    <option value="30d">Last 30 days</option>
                    <option value="all">All (up to 500 events)</option>
                  </select>
                  <button
                    type="button"
                    className="acct-solid-btn"
                    disabled={auditBusy}
                    onClick={async () => {
                      setAuditBusy(true);
                      setAuditErr(null);
                      try {
                        const nowMs = Date.now();
                        const sinceMap: Record<"24h" | "7d" | "30d" | "all", string | undefined> = {
                          "24h": new Date(nowMs - 86_400_000).toISOString(),
                          "7d": new Date(nowMs - 7 * 86_400_000).toISOString(),
                          "30d": new Date(nowMs - 30 * 86_400_000).toISOString(),
                          all: undefined,
                        };
                        const out = await cloudApi.exportAuditLog({
                          since: sinceMap[auditRange],
                          limit: 500,
                        });
                        setAuditResult({
                          event_count: out.event_count,
                          exported_at: out.exported_at,
                          sha256_digest: out.sha256_digest,
                        });
                        const blob = new Blob([out.events_jsonl], {
                          type: "application/x-ndjson;charset=utf-8",
                        });
                        const url = URL.createObjectURL(blob);
                        const a = document.createElement("a");
                        a.href = url;
                        a.download = `orbit-audit-${bootstrap.tenant_id}-${new Date().toISOString().slice(0, 10)}.jsonl`;
                        a.click();
                        URL.revokeObjectURL(url);
                      } catch (e) {
                        setAuditErr(e instanceof Error ? e.message : "Audit export failed");
                      } finally {
                        setAuditBusy(false);
                      }
                    }}
                  >
                    {auditBusy ? "EXPORTING..." : "EXPORT AUDIT JSONL"}
                  </button>
                </div>

                {auditErr && (
                  <div role="alert" className="console-banner-err">
                    {auditErr}
                  </div>
                )}

                {auditResult && (
                  <div
                    style={{
                      padding: "12px 14px",
                      borderRadius: 8,
                      background: "var(--bg-inset)",
                      border: "1px solid var(--border-hairline)",
                      display: "grid",
                      gap: 6,
                      fontSize: 12.5,
                    }}
                  >
                    <div className="mono" style={{ color: "var(--ink-primary)" }}>
                      Events: {auditResult.event_count} · Exported: {auditResult.exported_at}
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                      <code className="mono" style={{ color: "var(--ink-muted)", overflowWrap: "anywhere" }}>
                        SHA-256: {auditResult.sha256_digest || "—"}
                      </code>
                      {auditResult.sha256_digest && (
                        <button
                          type="button"
                          className="acct-hairline-btn"
                          style={{ minHeight: 28, padding: "0 8px", fontSize: 10.5 }}
                          onClick={() => {
                            navigator.clipboard?.writeText(auditResult.sha256_digest);
                            setCopiedAuditDigest(true);
                            window.setTimeout(() => setCopiedAuditDigest(false), 1500);
                          }}
                        >
                          {copiedAuditDigest ? "COPIED" : "COPY DIGEST"}
                        </button>
                      )}
                    </div>
                  </div>
                )}
              </div>
            </section>

            <form onSubmit={handleDeleteWorkspace} className="console-danger-zone">
              <div style={{ fontSize: 13, color: "var(--status-danger)", fontWeight: 600 }}>
                Danger Zone — Delete Workspace
              </div>
              <div style={{ fontSize: 12.5, color: "var(--ink-muted)" }}>
                Cancels active tasks, revokes all <code>orb_...</code> keys, shreds encrypted BYOK keys immediately, and retains statutory tax invoices for 8 years. Type{" "}
                <span className="mono">{bootstrap?.profile?.workspace_slug || bootstrap?.tenant_id}</span> to confirm:
              </div>
              <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                <input
                  className="acct-input mono"
                  style={{ flex: 1, minWidth: 220 }}
                  value={deleteConfirmInput}
                  onChange={(e) => setDeleteConfirmInput(e.target.value)}
                  placeholder={bootstrap?.profile?.workspace_slug || bootstrap?.tenant_id || "tenant_id"}
                />
                <button
                  type="submit"
                  className="btn btn-danger"
                  disabled={busy || !deleteConfirmInput.trim()}
                >
                  Delete Workspace
                </button>
              </div>
            </form>
          </div>
        )}
        {accountNav === "dashboard" && (
        <DashboardView
          data={dashboardData}
          loading={dashboardLoading}
          error={dashboardError}
          advancedMode={advancedMode}
          unit={unit}
          onUnitChange={setUnit}
          inrPerUsd={92.83}
          range={dashRange}
          onRangeChange={setDashRange}
          customFrom={dashCustomFrom}
          customTo={dashCustomTo}
          onCustomDatesChange={(f, t) => {
            setDashCustomFrom(f);
            setDashCustomTo(t);
          }}
          projectId={dashProjectId}
          onProjectChange={setDashProjectId}
          onRefresh={() => void loadDashboard(true)}
          onOpenRecharge={() => handleAccountNav("credits")}
          onOpenProject={() => handleAccountNav("projects")}
          onNavigate={(section) => handleAccountNav(section)}
          onVerifyKey={async (kid) => {
            await consoleApi.verifyProviderKey(kid);
            await loadDashboard();
          }}
          onRenameKey={async (kid, name) => {
            await consoleApi.renameProviderKey(kid, name);
            await loadDashboard();
          }}
          onRenameOrbitKey={async (kid, name) => {
            await consoleApi.renameOrbitApiKey(kid, name);
            await loadDashboard();
          }}
          onRevokeOrbitKey={async (kid) => {
            await consoleApi.revokeOrbitApiKey(kid);
            await loadDashboard();
          }}
          onExportCsv={async () => {
            try {
              setErrorMsg(null);
              const csv = await consoleApi.downloadLedgerCsv({
                range: dashRange,
                project_id: dashProjectId,
              });
              const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
              const url = URL.createObjectURL(blob);
              const a = document.createElement("a");
              a.href = url;
              a.download = "orbit-ledger.csv";
              a.click();
              URL.revokeObjectURL(url);
              setStatusMsg("Downloaded ledger CSV.");
            } catch (err) {
              setErrorMsg(err instanceof Error ? err.message : "Failed to export ledger CSV");
            }
          }}
        />
        )}

      {accountNav === "projects" && (
        <ProjectsDirectoryView
          summary={consoleSummary}
          loading={consoleLoading}
          unit={unit}
          inrPerUsd={92.83}
          apiBaseUrl={
            bootstrap?.orbit_api_base_url && !/^https?:\/\/(127\.0\.0\.1|localhost)(:\d+)?\/?$/i.test(bootstrap.orbit_api_base_url)
              ? bootstrap.orbit_api_base_url
              : `${window.location.origin}/v1`
          }
          mcpUrl={`${window.location.origin}/api/mcp`}
          workspaceGuardrailLabel={
            bootstrap?.guardrails?.pii_preset
              ? `${bootstrap.guardrails.pii_preset.toUpperCase()} (${(bootstrap.guardrails.pii_mode || "mask") === "refuse" ? "Block" : "Mask"})`
              : "India DPDP (Mask)"
          }
          onOpenLiveRuns={() => handleAccountNav("runs")}
          onLoadGatewayRuns={async (projectId) => {
            const res = await consoleApi.listGatewayRuns({ project_id: projectId, limit: 25 });
            return res.runs ?? [];
          }}
          onTestConnection={async () => {
            const started = Date.now();
            const res = await cloudFetch("/api/cloud/test-call", { method: "POST" });
            const data = (await res.json().catch(() => ({}))) as {
              ok?: boolean;
              latency_ms?: number;
              message?: string;
              error?: string;
            };
            const latencyMs = data.latency_ms ?? Date.now() - started;
            return {
              ok: res.ok && Boolean(data.ok),
              latency_ms: latencyMs,
              summary:
                data.message ||
                (res.ok && data.ok
                  ? `Project connection verified in ${latencyMs}ms.`
                  : data.error || `Connection test returned HTTP ${res.status}.`),
            };
          }}
          onCreateProject={async (input) => {
            const created = await consoleApi.createProject(input);
            if (created?.project_id) {
              setConsoleSummary((prev) => {
                if (!prev) return prev;
                const exists = prev.projects.some((p) => p.project_id === created.project_id);
                return exists
                  ? prev
                  : { ...prev, projects: [created, ...prev.projects] };
              });
              try {
                const keyRes = await consoleApi.createOrbitApiKey({
                  name: `${created.slug || input.slug}-default`,
                  project_id: created.project_id,
                  roles: ["operator"],
                });
                upsertCreatedKeyLocally(keyRes.key);
              } catch (err) {
                pushToast({
                  variant: "error",
                  title:
                    err instanceof Error
                      ? `Project created, but auto-key creation failed: ${err.message}`
                      : "Project created, but default API key could not be auto-generated.",
                });
              }
            }
            await loadConsoleSummary();
            return created;
          }}
          onUpdateProject={async (pid, patch) => {
            await consoleApi.updateProject(pid, patch);
            await loadConsoleSummary();
          }}
          onDeleteProject={async (pid, force) => {
            await consoleApi.deleteProject(pid, force);
            await loadConsoleSummary();
          }}
          onGenerateKey={async (projectId, name) => {
            const res = await consoleApi.createOrbitApiKey({
              name,
              project_id: projectId,
              roles: ["operator"],
            });
            upsertCreatedKeyLocally(res.key);
            void loadConsoleSummary();
            return res;
          }}
          onRevealKey={async (kid) => {
            const res = await consoleApi.revealApiKey(kid);
            return res.api_key;
          }}
          onRevokeKey={async (kid) => {
            await consoleApi.revokeOrbitApiKey(kid);
            await loadConsoleSummary();
          }}
          onRotateKey={async (kid) => {
            const res = await consoleApi.rotateApiKey(kid);
            setApiKeys((prev) =>
              prev.map((k) =>
                k.key_id === kid ? { ...k, revoked_at: new Date().toISOString() } : k,
              ),
            );
            setConsoleSummary((prev) =>
              prev
                ? {
                    ...prev,
                    api_keys: prev.api_keys.map((k) =>
                      k.key_id === kid ? { ...k, revoked_at: new Date().toISOString() } : k,
                    ),
                  }
                : prev,
            );
            upsertCreatedKeyLocally(res.key);
            void loadConsoleSummary();
          }}
          onLoadMemory={(pid) => consoleApi.listProjectMemory(pid)}
          onUpsertMemory={async (pid, payload) => {
            await consoleApi.upsertProjectMemory(pid, payload);
          }}
          onDeleteMemoryKey={async (pid, key) => {
            await consoleApi.deleteProjectMemoryKey(pid, key);
          }}
          onClearMemory={async (pid) => {
            await consoleApi.clearProjectMemory(pid);
          }}
          onLoadLogs={(pid, params) =>
            consoleApi.listProjectLogs(
              pid,
              params
                ? {
                    ...params,
                    severity: params.severity as
                      | "critical"
                      | "warning"
                      | "info"
                      | "all"
                      | undefined,
                  }
                : undefined,
            )
          }
          onNotify={(title, variant) =>
            pushToast({ title, variant: variant === "error" ? "error" : "success" })
          }
        />
      )}

      {accountNav === "console" && (
        <ConsoleCommandCenter
          summary={consoleSummary}
          loading={consoleLoading}
          unit={unit}
          inrPerUsd={92.83}
          apiBaseUrl={
            bootstrap?.orbit_api_base_url && !/^https?:\/\/(127\.0\.0\.1|localhost)(:\d+)?\/?$/i.test(bootstrap.orbit_api_base_url)
              ? bootstrap.orbit_api_base_url
              : `${window.location.origin}/v1`
          }
          mcpUrl={`${window.location.origin}/api/mcp`}
          guardrailsLabel={
            bootstrap?.guardrails?.pii_preset
              ? `${bootstrap.guardrails.pii_preset.toUpperCase()} · ${bootstrap.guardrails.pii_mode || "mask"}`
              : "Balanced · Mask"
          }
          guardrailsCapLabel={
            dailyCapUsd && Number(dailyCapUsd) > 0
              ? `$${dailyCapUsd}/day cap`
              : "No daily cap"
          }
          onNavigate={(section) => handleAccountNav(section)}
          onOpenProject={() => handleAccountNav("projects")}
          onRunTestCall={async () => {
            const started = Date.now();
            const res = await cloudFetch("/api/cloud/test-call", { method: "POST" });
            const data = (await res.json().catch(() => ({}))) as {
              ok?: boolean;
              latency_ms?: number;
              message?: string;
              error?: string;
              provider?: string;
              model?: string;
            };
            const latencyMs = data.latency_ms ?? Date.now() - started;
            return {
              ok: res.ok && Boolean(data.ok),
              status: res.status,
              latency_ms: latencyMs,
              provider: data.provider,
              model: data.model,
              error_code: !res.ok ? data.error || `HTTP_${res.status}` : undefined,
              summary:
                data.message ||
                (res.ok && data.ok
                  ? `Governed check passed in ${latencyMs}ms.`
                  : `Test call returned HTTP ${res.status}.`),
              raw: data,
            };
          }}
        />
      )}

      {accountNav === "provider-keys" && (
        <div style={{ display: "grid", gap: 20 }}>
          <ConsoleView
            summary={consoleSummary}
            loading={consoleLoading}
            advancedMode={advancedMode}
            unit={unit}
            inrPerUsd={92.83}
            onAddProviderKey={async (input) => {
              const created = await consoleApi.addProviderKey(input);
              await loadConsoleSummary();
              return created;
            }}
            onRenameProviderKey={async (kid, name) => {
              await consoleApi.renameProviderKey(kid, name);
              await loadConsoleSummary();
            }}
            onToggleProviderKey={async (kid, enabled) => {
              await consoleApi.toggleProviderKey(kid, enabled);
              await loadConsoleSummary();
            }}
            onDeleteProviderKey={async (kid) => {
              await consoleApi.deleteProviderKey(kid);
              await loadConsoleSummary();
            }}
            onVerifyProviderKey={async (kid) => {
              const verified = await consoleApi.verifyProviderKey(kid);
              await loadConsoleSummary();
              return verified;
            }}
            onReorderProviderKeys={async (ids) => {
              await consoleApi.reorderProviderKeys(ids);
              await loadConsoleSummary();
            }}
            onCreateProject={async (input) => {
              const created = await consoleApi.createProject(input);
              if (created?.project_id) {
                setConsoleSummary((prev) => {
                  if (!prev) return prev;
                  const exists = prev.projects.some((p) => p.project_id === created.project_id);
                  return exists
                    ? prev
                    : { ...prev, projects: [created, ...prev.projects] };
                });
                try {
                  const keyRes = await consoleApi.createOrbitApiKey({
                    name: `${created.slug || input.slug}-default`,
                    project_id: created.project_id,
                    roles: ["operator"],
                  });
                  upsertCreatedKeyLocally(keyRes.key);
                } catch (err) {
                  pushToast({
                    variant: "error",
                    title:
                      err instanceof Error
                        ? `Project created, but auto-key creation failed: ${err.message}`
                        : "Project created, but default API key could not be auto-generated.",
                  });
                }
              }
              await loadConsoleSummary();
            }}
            onUpdateProject={async (pid, patch) => {
              await consoleApi.updateProject(pid, patch);
              await loadConsoleSummary();
            }}
            onDeleteProject={async (pid) => {
              await consoleApi.deleteProject(pid);
              await loadConsoleSummary();
            }}
            onCreateOrbitKey={async (input) => {
              const res = await consoleApi.createOrbitApiKey({
                ...input,
                roles: input.roles ?? ["operator"],
              });
              // Never store or render raw plaintext keys in DOM; update list immediately with masked metadata.
              upsertCreatedKeyLocally(res.key);
              void loadConsoleSummary();
              return res;
            }}
            onRenameOrbitKey={async (kid, name) => {
              await consoleApi.renameOrbitApiKey(kid, name);
              await loadConsoleSummary();
            }}
            onRevokeOrbitKey={async (kid) => {
              await consoleApi.revokeOrbitApiKey(kid);
              await loadConsoleSummary();
            }}
            onRevealOrbitKey={(kid) => consoleApi.revealApiKey(kid)}
            onRotateOrbitKey={async (kid, opts) => {
              const res = await consoleApi.rotateApiKey(kid, opts);
              setApiKeys((prev) =>
                prev.map((k) =>
                  k.key_id === kid ? { ...k, revoked_at: new Date().toISOString() } : k,
                ),
              );
              setConsoleSummary((prev) =>
                prev
                  ? {
                      ...prev,
                      api_keys: prev.api_keys.map((k) =>
                        k.key_id === kid ? { ...k, revoked_at: new Date().toISOString() } : k,
                      ),
                    }
                  : prev,
              );
              upsertCreatedKeyLocally(res.key);
              void loadConsoleSummary();
              return res;
            }}
            onLoadProjectLogs={(pid, params) => consoleApi.listProjectLogs(pid, params)}
            onLoadConnectKit={(pid) => consoleApi.getConnectKit(pid)}
            onLoadProjectMemory={(pid) => consoleApi.listProjectMemory(pid)}
            onUpsertProjectMemory={(pid, payload) => consoleApi.upsertProjectMemory(pid, payload)}
            onDeleteProjectMemoryKey={(pid, key) => consoleApi.deleteProjectMemoryKey(pid, key)}
            onClearProjectMemory={(pid) => consoleApi.clearProjectMemory(pid)}
            onOpenRecharge={() => handleAccountNav("credits")}
          />
          {activation ? (
            activation.completed_steps >= activation.total_steps ? (
              <div
                className="card"
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  flexWrap: "wrap",
                  gap: 12,
                  padding: "0.75rem 1rem",
                  background: "var(--bg-inset)",
                }}
              >
                <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: 13, color: "var(--ink-primary)" }}>
                  <span style={{ color: "var(--status-ok)", fontWeight: 700 }} aria-hidden="true">✓</span>
                  <span>
                    Workspace activation complete ({activation.completed_steps}/{activation.total_steps})
                  </span>
                </div>
                <button
                  type="button"
                  className="btn"
                  style={{ minHeight: 30, fontSize: 12.5, padding: "0 0.7rem" }}
                  onClick={() => setShowConnectStudio((v) => !v)}
                >
                  <Terminal size={13} /> {showConnectStudio ? "Hide MCP studio" : "Open AI / MCP studio"}
                </button>
              </div>
            ) : (
            <SpotlightCard
              className="console-surface"
              spotlightColor="rgba(229, 152, 75, 0.14)"
            >
              <div style={{ display: "grid", gap: 16 }}>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 12 }}>
                  <div>
                    <div style={{ fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
                      Workspace Activation ({activation.completed_steps} of {activation.total_steps} complete)
                    </div>
                    <div style={{ fontSize: 13, color: "var(--ink-secondary)", marginTop: 2 }}>
                      {activation.first_governed_request_received
                        ? "Your workspace is live and verified for governed inference."
                        : "Complete the steps below to send your first zero-trust governed request."}
                    </div>
                  </div>
                  <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
                    {apiKeys.filter((k) => !k.revoked_at).length === 0 ? (
                      <button type="button" className="btn btn-primary" onClick={() => handleAccountNav("api-keys")} disabled={busy}>
                        <KeyRound size={14} /> Generate Project API Key
                      </button>
                    ) : (
                      <button type="button" className="btn" onClick={() => setShowConnectStudio((v) => !v)}>
                        <Terminal size={14} /> {showConnectStudio ? "Hide MCP Studio" : "Open AI / MCP Studio"}
                      </button>
                    )}
                  </div>
                </div>

                <div className="console-step-rail">
                  {[
                    { label: "Workspace Setup", ok: activation.onboarding_completed },
                    { label: "BYOK Provider Key", ok: activation.byok_configured },
                    { label: "Guardrails Policy", ok: activation.guardrails_configured },
                    { label: "Mint API Key", ok: activation.api_key_minted },
                    { label: "First Governed Call", ok: activation.first_governed_request_received },
                  ].map((step) => (
                    <div
                      key={step.label}
                      className={`console-step-pill ${step.ok ? "is-done" : ""}`}
                    >
                      <span aria-hidden="true">{step.ok ? "✓" : "○"}</span>
                      <span>{step.label}</span>
                    </div>
                  ))}
                </div>
              </div>
            </SpotlightCard>
            )
          ) : null}

          {showConnectStudio ? (
            <ConnectOrbitPanel
              apiBaseUrl={bootstrap?.orbit_api_base_url ?? ""}
              portalOrigin={window.location.origin}
              siteBaseUrl={SITE_BASE}
              freshApiKey={null}
              onClose={() => setShowConnectStudio(false)}
            />
          ) : null}

          <section className="console-surface" style={{ display: "grid", gap: 14 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
              <div>
                <h2 style={{ margin: 0, fontSize: 16, fontWeight: 600 }}>PII &amp; Spend Guardrails</h2>
                <p style={{ margin: "4px 0 0", fontSize: 13, color: "var(--ink-secondary)" }}>
                  Enforce compliance redaction and hard daily spend limits before inference leaves the kernel.
                </p>
              </div>
              <span className="badge" style={{ cursor: "default" }}>
                {bootstrap?.guardrails?.pii_mode ?? "off"} · {bootstrap?.guardrails?.pii_preset ?? "default"}
              </span>
            </div>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <button type="button" className="btn btn-sm" onClick={() => applyGuardrailPreset("mask", "dpdp")} disabled={busy}>
                <ShieldCheck size={14} /> India DPDP
              </button>
              <button type="button" className="btn btn-sm" onClick={() => applyGuardrailPreset("mask", "gdpr")} disabled={busy}>
                <ShieldCheck size={14} /> EU GDPR
              </button>
              <button type="button" className="btn btn-sm" onClick={() => applyGuardrailPreset("mask", "hipaa")} disabled={busy}>
                <ShieldCheck size={14} /> US HIPAA
              </button>
              <button type="button" className="btn btn-sm" onClick={() => applyGuardrailPreset("mask", "all")} disabled={busy}>
                <ShieldCheck size={14} /> Strict All
              </button>
            </div>
            <div style={{ display: "flex", gap: 20, flexWrap: "wrap", alignItems: "center", fontSize: 13 }}>
              <label style={{ display: "flex", alignItems: "center", gap: 8, color: "var(--ink-secondary)" }}>
                Daily Cap (USD)
                <input
                  className="input mono"
                  style={{ width: 96, minHeight: 38 }}
                  value={dailyCapUsd}
                  onChange={(e) => setDailyCapUsd(e.target.value)}
                />
              </label>
              <label style={{ display: "flex", alignItems: "center", gap: 8, color: "var(--ink-secondary)", cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={loopHealing}
                  onChange={(e) => setLoopHealing(e.target.checked)}
                />
                Enforce 4-Tier Loop Self-Healing
              </label>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={busy}
                onClick={() =>
                  void applyGuardrailPreset(
                    bootstrap?.guardrails?.pii_mode ?? "mask",
                    bootstrap?.guardrails?.pii_preset ?? "dpdp",
                  )
                }
              >
                Save Guardrails
              </button>
            </div>
          </section>

          <section className="console-surface" style={{ display: "grid", gap: 14 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
              <div>
                <h2 style={{ margin: 0, fontSize: 16, fontWeight: 600 }}>Quickstart &amp; Verification</h2>
                <p style={{ margin: "4px 0 0", fontSize: 13, color: "var(--ink-secondary)" }}>
                  Point any OpenAI-compatible SDK to ORBIT and run a governed test call.
                </p>
              </div>
              <div style={{ display: "flex", gap: 6 }}>
                {(["python", "typescript", "curl"] as SdkTab[]).map((t) => (
                  <button key={t} type="button" className={`btn btn-sm ${sdkTab === t ? "btn-primary" : ""}`} onClick={() => setSdkTab(t)}>
                    {t}
                  </button>
                ))}
              </div>
            </div>
            <pre className="console-code-pre mono">{snippet}</pre>
            <div style={{ display: "flex", gap: 12, alignItems: "center", flexWrap: "wrap" }}>
              <button type="button" className="btn btn-primary" onClick={runTestCall} disabled={busy}>
                <Play size={14} /> Run Governed Test Call
              </button>
              {testResult ? (
                <span className="console-banner-ok mono" style={{ display: "inline-flex", alignItems: "center", gap: 6, padding: "7px 12px" }}>
                  <CheckCircle2 size={14} /> {testResult}
                </span>
              ) : null}
            </div>
          </section>
        </div>
      )}

      {accountNav === "mcp" && (
        <div style={{ display: "grid", gap: 20 }}>
          <div>
            <div className="acct-eyebrow">DEVELOPER &amp; KEYS</div>
            <h1 className="acct-display-title">MCP CONNECT</h1>
            <p className="acct-subtitle">
              Connect Claude Code, Cursor, Windsurf, or any OpenAI-compatible SDK to ORBIT&apos;s governed gateway.
            </p>
          </div>
          <ConnectOrbitPanel
            apiBaseUrl={bootstrap?.orbit_api_base_url ?? ""}
            portalOrigin={window.location.origin}
            siteBaseUrl={SITE_BASE}
            freshApiKey={null}
            onClose={() => handleAccountNav("console")}
          />
        </div>
      )}

      {accountNav === "guardrails" && (
        <GuardrailsView
          initialPreset={bootstrap?.guardrails?.pii_preset ?? "dpdp"}
          initialMode={bootstrap?.guardrails?.pii_mode ?? "mask"}
          initialDailyCapUsd={dailyCapUsd}
          initialLoopHealing={loopHealing}
          busy={busy}
          onSave={async ({ pii_mode, pii_preset, dailyCapUsd: nextCap, loopHealing: nextLoop }) => {
            setDailyCapUsd(nextCap);
            setLoopHealing(nextLoop);
            await applyGuardrailPreset(pii_mode, pii_preset);
          }}
          onOpenProjects={() => handleAccountNav("projects")}
        />
      )}

      {accountNav === "credits" && (
        <UsageCreditsView
          balanceNanoUsd={bootstrap?.credits?.balance_nano_usd ?? 0}
          ledger={bootstrap?.credits?.ledger ?? []}
          checkoutTab={checkoutTab}
          onCheckoutTabChange={setCheckoutTab}
          checkoutMsg={checkoutMsg}
          busy={busy}
          onStartRazorpay={(packId) => void startRazorpayCheckout(packId)}
          onStartDodo={(packId) => void startDodoCheckout(packId)}
          onOpenBilling={() => handleAccountNav("billing")}
        />
      )}

      {accountNav === "billing" && (
        <PlanInvoicesView
          balanceNanoUsd={bootstrap?.credits?.balance_nano_usd ?? 0}
          countryCode={bootstrap?.profile?.billing?.country_code ?? "IN"}
          stateCode={bootstrap?.profile?.billing?.state_code ?? ""}
          gstin={bootstrap?.profile?.billing?.gstin ?? ""}
          billingEmail={bootstrap?.profile?.billing?.billing_email ?? bootstrap?.email ?? ""}
          invoices={invoices}
          formatMinorUnits={fmtMoney}
          onAddCredits={() => handleAccountNav("credits")}
          onEditTaxDetails={() => handleAccountNav("profile")}
          onPreviewSample={openSampleKycInvoice}
          onSelectInvoice={(inv) => {
            const full = invoices.find((i) => i.invoice_id === inv.invoice_id);
            if (full) setSelectedInvoice(full);
          }}
        />
      )}

      {accountNav === "api-keys" && (
        <div style={{ display: "grid", gap: 20 }}>
          <ApiKeysView
            projects={consoleSummary?.projects ?? []}
            apiKeys={(consoleSummary?.api_keys ?? apiKeys) as ConsoleSummary["api_keys"]}
            busy={busy}
            onCreateProjectKey={async ({ name, project_id }) => {
              const res = await consoleApi.createOrbitApiKey({
                name,
                project_id,
                roles: ["operator"],
              });
              upsertCreatedKeyLocally(res.key);
              void loadConsoleSummary();
            }}
            onRevealKey={async (kid) => {
              const r = await consoleApi.revealApiKey(kid);
              return r.api_key;
            }}
            onRotateKey={async (kid) => {
              const res = await consoleApi.rotateApiKey(kid, { revoke_old: true });
              setApiKeys((prev) =>
                prev.map((k) =>
                  k.key_id === kid ? { ...k, revoked_at: new Date().toISOString() } : k,
                ),
              );
              setConsoleSummary((prev) =>
                prev
                  ? {
                      ...prev,
                      api_keys: prev.api_keys.map((k) =>
                        k.key_id === kid ? { ...k, revoked_at: new Date().toISOString() } : k,
                      ),
                    }
                  : prev,
              );
              upsertCreatedKeyLocally(res.key);
              void loadConsoleSummary();
            }}
            onRevokeKey={async (kid) => {
              await revokeApiKey(kid);
            }}
            onOpenConnectStudio={() => setShowConnectStudio((v) => !v)}
            onGoToProjects={() => handleAccountNav("console")}
            onNotify={(title, variant) => {
              setNotifIsErr(variant === "error");
              setStatusMsg(title);
            }}
          />
          {showConnectStudio ? (
            <ConnectOrbitPanel
              apiBaseUrl={bootstrap?.orbit_api_base_url ?? ""}
              portalOrigin={window.location.origin}
              siteBaseUrl={SITE_BASE}
              freshApiKey={null}
              onClose={() => setShowConnectStudio(false)}
            />
          ) : null}
        </div>
      )}

      {accountNav === "members" && (
        <div style={{ display: "grid", gap: 20 }}>
          <div>
            <div className="acct-eyebrow">BILLING &amp; TEAM</div>
            <h1 className="acct-display-title">MEMBERS</h1>
            <p className="acct-subtitle">
              Organization team access, role assignments, and pending invitations.
            </p>
          </div>
          <section className="console-surface" style={{ display: "grid", gap: 12 }}>
            <h2 style={{ margin: 0, fontSize: 16, fontWeight: 600 }}>Team &amp; Organization Access</h2>
            {teamMsg ? (
              <div className="console-banner-ok">{teamMsg}</div>
            ) : null}
            {bootstrap?.profile?.account_type !== "organization" ? (
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", fontSize: 13, color: "var(--ink-secondary)", flexWrap: "wrap", gap: 10 }}>
                <span>Upgrade to an Organization workspace in Profile &amp; Privacy to invite teammates with scoped RBAC roles.</span>
                <button type="button" className="btn btn-sm" onClick={() => handleAccountNav("profile")}>
                  Go to Profile &amp; Privacy
                </button>
              </div>
            ) : (
              <div style={{ display: "grid", gap: 12 }}>
                <form onSubmit={sendTeamInvite} style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  <input
                    className="input"
                    type="email"
                    required
                    style={{ flex: 1, minWidth: 200 }}
                    placeholder="teammate@company.com"
                    value={inviteEmail}
                    onChange={(e) => setInviteEmail(e.target.value)}
                  />
                  <select className="input" style={{ width: 150 }} value={inviteRole} onChange={(e) => setInviteRole(e.target.value)}>
                    <option value="developer">Developer</option>
                    <option value="operator">Operator</option>
                    <option value="viewer">Viewer</option>
                    <option value="admin">Admin</option>
                  </select>
                  <button className="btn btn-primary" type="submit" disabled={busy}>Send Invite</button>
                </form>
                {latestInviteUrl ? (
                  <div className="console-code-pre mono" style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                    <span style={{ overflowWrap: "anywhere" }}>One-time invite link: {latestInviteUrl}</span>
                    <button type="button" className="btn btn-sm" onClick={() => void navigator.clipboard?.writeText(latestInviteUrl).catch(() => undefined)}>
                      Copy
                    </button>
                  </div>
                ) : null}
                {members.length > 0 ? (
                  <div style={{ fontSize: 13 }}>
                    <strong style={{ display: "block", marginBottom: 6 }}>Active Members ({members.length})</strong>
                    <div style={{ display: "grid", gap: 6 }}>
                      {members.map((m) => (
                        <div key={m.member_id} style={{ display: "flex", justifyContent: "space-between", alignItems: "center", padding: "6px 0", borderBottom: "1px solid var(--border-hairline)" }}>
                          <span className="mono">{m.email} · {m.role}</span>
                          <button type="button" className="btn btn-sm" onClick={() => void removeMember(m.member_id)} disabled={busy}>Remove</button>
                        </div>
                      ))}
                    </div>
                  </div>
                ) : null}
                {invites.length > 0 ? (
                  <div style={{ fontSize: 13 }}>
                    <strong style={{ display: "block", marginBottom: 6 }}>Invites ({invites.length})</strong>
                    <div style={{ display: "grid", gap: 6 }}>
                      {invites.map((iv) => (
                        <div key={iv.invite_id} style={{ display: "flex", justifyContent: "space-between", alignItems: "center", padding: "6px 0", borderBottom: "1px solid var(--border-hairline)" }}>
                          <span className="mono">{iv.email} · {iv.role} · {iv.status}</span>
                          {iv.status === "pending" ? (
                            <button type="button" className="btn btn-sm" onClick={() => void revokeInvite(iv.invite_id)} disabled={busy}>Revoke</button>
                          ) : null}
                        </div>
                      ))}
                    </div>
                  </div>
                ) : null}
              </div>
            )}
          </section>
        </div>
      )}
        </Suspense>
      </AccountLayout>

      {showSignOutConfirm ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="signout-confirm-title"
          style={{
            position: "fixed",
            inset: 0,
            zIndex: 80,
            background: "rgba(5, 7, 11, 0.78)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            padding: 16,
          }}
          onClick={() => setShowSignOutConfirm(false)}
        >
          <div
            className="acct-card"
            style={{ width: "min(420px, 100%)", display: "grid", gap: 14 }}
            onClick={(e) => e.stopPropagation()}
          >
            <h2 id="signout-confirm-title" className="acct-card-title" style={{ margin: 0 }}>
              Confirm Sign Out
            </h2>
            <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-secondary)" }}>
              Are you sure you want to sign out of {bootstrap?.email ?? "this session"}? You can sign back in anytime.
            </p>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button
                type="button"
                className="acct-hairline-btn"
                onClick={() => setShowSignOutConfirm(false)}
              >
                Cancel
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  setShowSignOutConfirm(false);
                  void handleSignOut();
                }}
              >
                Sign Out
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {pendingNavTarget !== null ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="unsaved-nav-title"
          onClick={() => setPendingNavTarget(null)}
          style={{
            position: "fixed",
            inset: 0,
            background: "rgba(0,0,0,0.72)",
            display: "grid",
            placeItems: "center",
            padding: 16,
            zIndex: 60,
          }}
        >
          <div
            className="acct-card"
            onClick={(e) => e.stopPropagation()}
            style={{ maxWidth: 420, width: "100%", padding: 22, display: "grid", gap: 14 }}
          >
            <h2 id="unsaved-nav-title" style={{ margin: 0, fontSize: 16, fontWeight: 700, color: "var(--ink-primary)" }}>
              Unsaved Profile Changes
            </h2>
            <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-muted)" }}>
              You have unsaved edits in your profile. Discard them and continue navigating?
            </p>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 10 }}>
              <button
                type="button"
                className="acct-hairline-btn"
                onClick={() => setPendingNavTarget(null)}
              >
                Keep Editing
              </button>
              <button
                type="button"
                className="acct-ivory-btn"
                onClick={() => {
                  const target = pendingNavTarget;
                  setProfileDirty(false);
                  setPendingNavTarget(null);
                  navigateApp(target);
                }}
              >
                Discard Changes
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {selectedInvoice ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="invoice-modal-title"
          onClick={() => setSelectedInvoice(null)}
          onKeyDown={(e) => {
            if (e.key === "Escape") setSelectedInvoice(null);
          }}
          style={{
            position: "fixed",
            inset: 0,
            background: "rgba(0,0,0,0.72)",
            display: "grid",
            placeItems: "center",
            padding: 16,
            zIndex: 50,
          }}
        >
          <div
            className="printable-invoice"
            onClick={(e) => e.stopPropagation()}
            style={{
              background: "#ffffff",
              color: "#111827",
              borderRadius: 10,
              maxWidth: 720,
              width: "100%",
              padding: 28,
              display: "grid",
              gap: 14,
              maxHeight: "90vh",
              overflowY: "auto",
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", borderBottom: "1px solid var(--ink-primary)", paddingBottom: 12, gap: 12 }}>
              <div>
                <div style={{ fontSize: 11, textTransform: "uppercase", letterSpacing: 1, color: "#6b7280" }}>
                  {selectedInvoice.document_kind === "tax_invoice"
                    ? "TAX INVOICE (CGST RULE 46)"
                    : selectedInvoice.document_kind === "export_receipt"
                      ? "EXPORT PAYMENT RECEIPT (DODO MOR)"
                      : "BILL OF SUPPLY"}
                </div>
                <h2 id="invoice-modal-title" style={{ margin: "4px 0 0", fontSize: 20 }}>
                  {selectedInvoice.invoice_number}
                </h2>
              </div>
              <div style={{ display: "flex", alignItems: "flex-start", gap: 14 }}>
                <div style={{ textAlign: "right", fontSize: 12 }}>
                  <div><strong>Issued:</strong> {selectedInvoice.issued_at.slice(0, 10)}</div>
                  <div><strong>FY:</strong> {selectedInvoice.fy_code}</div>
                  <div><strong>Payment Ref:</strong> {selectedInvoice.external_payment_id}</div>
                </div>
                <button
                  type="button"
                  aria-label="Close invoice modal"
                  onClick={() => setSelectedInvoice(null)}
                  style={{
                    background: "#ffffff",
                    color: "#111827",
                    border: "1px solid #d1d5db",
                    borderRadius: 6,
                    width: 32,
                    height: 32,
                    fontSize: 18,
                    lineHeight: 1,
                    cursor: "pointer",
                  }}
                >
                  ×
                </button>
              </div>
            </div>

            <div className="invoice-parties-grid" style={{ fontSize: 12 }}>
              <div>
                <div style={{ fontWeight: 700, marginBottom: 4 }}>Supplier</div>
                <div>{String(selectedInvoice.supplier_snapshot_json?.legal_name ?? "ORBIT Systems")}</div>
                <div>{String(selectedInvoice.supplier_snapshot_json?.address ?? "Bhubaneswar, Odisha 751001, India")}</div>
                <div>
                  State: {String(selectedInvoice.supplier_snapshot_json?.state_name ?? "Odisha")} (
                  {String(selectedInvoice.supplier_snapshot_json?.state_code ?? "21")})
                </div>
                <div>
                  GSTIN: {String(selectedInvoice.supplier_snapshot_json?.supplier_gstin ?? "Unregistered (Below Threshold)")}
                </div>
              </div>
              <div>
                <div style={{ fontWeight: 700, marginBottom: 4 }}>Recipient / Buyer</div>
                <div>{String(selectedInvoice.buyer_snapshot_json?.legal_name ?? selectedInvoice.tenant_id)}</div>
                <div>{String(selectedInvoice.buyer_snapshot_json?.billing_address ?? "-")}</div>
                <div>Place of Supply: {selectedInvoice.place_of_supply}</div>
                <div>GSTIN: {String(selectedInvoice.buyer_snapshot_json?.gstin ?? "Unregistered / None")}</div>
              </div>
            </div>

            <div className="table-wrap">
              <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 12, borderTop: "1px solid var(--ink-primary)", borderBottom: "1px solid var(--ink-primary)" }}>
                <thead>
                  <tr style={{ textAlign: "left", background: "#f9fafb" }}>
                    <th style={{ padding: "8px 6px" }}>Description</th>
                    <th style={{ padding: "8px 6px" }}>SAC</th>
                    <th style={{ padding: "8px 6px", textAlign: "right" }}>Taxable</th>
                    <th style={{ padding: "8px 6px", textAlign: "right" }}>CGST</th>
                    <th style={{ padding: "8px 6px", textAlign: "right" }}>SGST</th>
                    <th style={{ padding: "8px 6px", textAlign: "right" }}>IGST</th>
                    <th style={{ padding: "8px 6px", textAlign: "right" }}>Total</th>
                  </tr>
                </thead>
                <tbody>
                  <tr>
                    <td style={{ padding: "8px 6px" }}>{selectedInvoice.line_description}</td>
                    <td style={{ padding: "8px 6px" }}>{selectedInvoice.sac_code}</td>
                    <td style={{ padding: "8px 6px", textAlign: "right" }}>{fmtMoney(selectedInvoice.taxable_minor_units, selectedInvoice.currency)}</td>
                    <td style={{ padding: "8px 6px", textAlign: "right" }}>{fmtMoney(selectedInvoice.cgst_minor_units, selectedInvoice.currency)}</td>
                    <td style={{ padding: "8px 6px", textAlign: "right" }}>{fmtMoney(selectedInvoice.sgst_minor_units, selectedInvoice.currency)}</td>
                    <td style={{ padding: "8px 6px", textAlign: "right" }}>{fmtMoney(selectedInvoice.igst_minor_units, selectedInvoice.currency)}</td>
                    <td style={{ padding: "8px 6px", textAlign: "right", fontWeight: 700 }}>{fmtMoney(selectedInvoice.total_minor_units, selectedInvoice.currency)}</td>
                  </tr>
                </tbody>
              </table>
            </div>

            <div style={{ display: "flex", justifyContent: "space-between", fontSize: 11, color: "#4b5563" }}>
              <span>Reverse Charge: {selectedInvoice.reverse_charge ? "Yes" : "No"}</span>
              <span>Credited Wallet Amount: {formatUsd(selectedInvoice.credited_nano_usd)}</span>
            </div>

            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button
                type="button"
                className="btn"
                style={{ background: "#ffffff", color: "#111827", border: "1px solid #d1d5db" }}
                onClick={() => setSelectedInvoice(null)}
              >
                Close
              </button>
              <button type="button" className="btn btn-primary" onClick={() => window.print()}>
                Print / Save PDF
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </>
  );
}

export default function App() {
  return <AppInner />;
}
