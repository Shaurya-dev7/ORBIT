import React, { useCallback, useEffect, useState } from "react";
import {
  CheckCircle2,
  CreditCard,
  KeyRound,
  Lock,
  Play,
  ShieldCheck,
  Terminal,
  Trash2,
} from "lucide-react";
import { ConnectOrbitPanel } from "./components/ConnectOrbitPanel";
import { OrbitAuthPage } from "./components/OrbitAuthPage";
import { OrbitCloudDocs } from "./components/OrbitCloudDocs";
import { OrbitCloudLanding } from "./components/OrbitCloudLanding";
import { restoreNeonSessionJwt, signOutNeon } from "./lib/neonAuth";
import {
  captureHandoffFromWindow,
  clearStoredHandoff,
  type CloudHandoffState,
} from "./lib/handoff";

type TabId = "onboarding" | "wallet" | "keys";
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

const SITE_BASE = (
  (import.meta.env.VITE_SITE_URL as string | undefined) || "https://orbitkernel.dev"
).replace(/\/+$/, "");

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

const GSTIN_REGEX = /^[0-9]{2}[A-Z]{5}[0-9]{4}[A-Z][1-9A-Z]Z[0-9A-Z]$/;
const PERSONAL_EMAIL_DOMAINS = ["gmail.com", "yahoo.com", "outlook.com", "hotmail.com"];

interface ApiKeyItem {
  key_id: string;
  name: string;
  key_prefix: string;
  roles: string[];
  revoked_at?: string | null;
  created_at: string;
}

const PROVIDERS = ["openai", "anthropic", "gemini", "nvidia", "openrouter"];

function formatUsd(nanoUsd: number | undefined): string {
  const val = (nanoUsd ?? 0) / 1_000_000_000;
  return `$${val.toFixed(4)}`;
}

export default function App() {
  const neonAuthUrl = import.meta.env.VITE_NEON_AUTH_URL as string | undefined;
  const [devEmail, setDevEmail] = useState<string>(
    () => localStorage.getItem("orbit_cloud_dev_email") ?? "",
  );
  const [jwtToken, setJwtToken] = useState<string>(
    () => localStorage.getItem("orbit_cloud_jwt") ?? "",
  );
  const [tab, setTab] = useState<TabId>("onboarding");
  const [sdkTab, setSdkTab] = useState<SdkTab>("python");

  const [bootstrap, setBootstrap] = useState<BootstrapPayload | null>(null);
  const [apiKeys, setApiKeys] = useState<ApiKeyItem[]>([]);
  const [freshApiKey, setFreshApiKey] = useState<string | null>(null);
  const [showConnectStudio, setShowConnectStudio] = useState<boolean>(false);
  const [selectedProvider, setSelectedProvider] = useState("openai");
  const [providerSecretInput, setProviderSecretInput] = useState("");
  const [dailyCapUsd, setDailyCapUsd] = useState("25");
  const [loopHealing, setLoopHealing] = useState(true);
  const [testResult, setTestResult] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Stage 1-3 Progressive Onboarding & Billing Profile
  const [handoff] = useState<CloudHandoffState | null>(() => captureHandoffFromWindow());
  const [showAuth, setShowAuth] = useState<boolean>(() => {
    const p = new URLSearchParams(window.location.search).get("intent");
    return p === "login" || p === "signup" || p === "credits";
  });
  const [showDocs, setShowDocs] = useState<boolean>(() => {
    return (
      window.location.pathname.startsWith("/docs") ||
      new URLSearchParams(window.location.search).get("view") === "docs"
    );
  });
  const [signupConsent, setSignupConsent] = useState(false);
  const [onboardAccountType, setOnboardAccountType] = useState<"individual" | "organization">(
    () => (handoff?.workspace === "organization" ? "organization" : "individual"),
  );
  const [onboardWorkspaceName, setOnboardWorkspaceName] = useState("");
  const [onboardOrgName, setOnboardOrgName] = useState("");
  const [onboardSlug, setOnboardSlug] = useState("");
  const [onboardRole, setOnboardRole] = useState("founder");
  const [onboardTeamSize, setOnboardTeamSize] = useState("2-10");
  const [onboardPreset, setOnboardPreset] = useState("dpdp");
  const [onboardConsent, setOnboardConsent] = useState(false);

  const [billAccountType, setBillAccountType] = useState<"individual" | "organization">("individual");
  const [billOrgName, setBillOrgName] = useState("");
  const [billCountry, setBillCountry] = useState("IN");
  const [billState, setBillState] = useState("");
  const [billLegalEntity, setBillLegalEntity] = useState("");
  const [billGstin, setBillGstin] = useState("");
  const [billEmail, setBillEmail] = useState("");
  const [billAddress, setBillAddress] = useState("");
  const [billPhone, setBillPhone] = useState("");
  const [billSavedMsg, setBillSavedMsg] = useState<string | null>(null);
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

  const loadPortal = useCallback(async () => {
    if (!jwtToken && !devEmail) return;
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await fetch("/api/cloud/bootstrap", {
        method: "POST",
        headers: authHeaders(),
      });
      if (!res.ok) {
        const err = (await res.json().catch(() => ({}))) as { message?: string };
        throw new Error(err.message ?? `Bootstrap failed (${res.status})`);
      }
      const data = (await res.json()) as BootstrapPayload;
      setBootstrap(data);
      if (data.onboarding_completed && handoff) {
        if (handoff.intent === "credits") {
          setTab("wallet");
          if (handoff.currency === "USD") setCheckoutTab("usd");
          else if (handoff.currency === "INR") setCheckoutTab("inr");
        } else if (handoff.intent === "mcp") {
          setTab("onboarding");
          setShowConnectStudio(true);
        }
        clearStoredHandoff();
      }
      if (data.guardrails?.daily_spend_cap_nano_usd) {
        setDailyCapUsd(String(data.guardrails.daily_spend_cap_nano_usd / 1_000_000_000));
      }
      if (typeof data.guardrails?.enforce_loop_healing === "boolean") {
        setLoopHealing(data.guardrails.enforce_loop_healing);
      }
      if (data.email && !onboardWorkspaceName) {
        const prefix = data.email.split("@")[0] || "My";
        setOnboardWorkspaceName(`${prefix}'s Workspace`);
      }
      if (data.profile) {
        setBillAccountType(data.profile.account_type);
        setBillOrgName(data.profile.organization_name ?? "");
        setBillCountry(data.profile.billing?.country_code ?? "IN");
        setBillState(data.profile.billing?.state_code ?? "");
        setBillLegalEntity(data.profile.billing?.legal_entity_name ?? "");
        setBillGstin(data.profile.billing?.gstin ?? "");
        setBillEmail(data.profile.billing?.billing_email ?? data.email ?? "");
        setBillAddress(data.profile.billing?.billing_address ?? "");
        setBillPhone(data.profile.billing?.phone ?? "");
      } else if (data.email) {
        setBillEmail(data.email);
      }

      const [keysRes, invRes, actRes, teamRes, wsRes] = await Promise.all([
        fetch("/api/cloud/api-keys", { headers: authHeaders() }),
        fetch("/api/cloud/invoices", { headers: authHeaders() }),
        fetch("/api/cloud/activation", { headers: authHeaders() }),
        fetch("/api/cloud/team", { headers: authHeaders() }),
        fetch("/api/cloud/workspaces", { headers: authHeaders() }),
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
          headers: authHeaders(),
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
      setErrorMsg(e instanceof Error ? e.message : "Failed to load portal");
    } finally {
      setBusy(false);
    }
  }, [authHeaders, jwtToken, devEmail]);

  useEffect(() => {
    void loadPortal();
  }, [loadPortal]);

  useEffect(() => {
    if (jwtToken || devEmail || !neonAuthUrl) return;
    let cancelled = false;
    void restoreNeonSessionJwt(neonAuthUrl).then((res) => {
      if (cancelled || !res?.token) return;
      localStorage.setItem("orbit_cloud_jwt", res.token);
      setJwtToken(res.token);
    });
    return () => {
      cancelled = true;
    };
  }, [jwtToken, devEmail, neonAuthUrl]);

  const handleNeonAuthenticated = (token: string) => {
    localStorage.setItem("orbit_cloud_jwt", token);
    setJwtToken(token);
  };

  const handleDevSignIn = (email: string) => {
    const cleaned = email.trim();
    if (!cleaned) return;
    localStorage.setItem("orbit_cloud_dev_email", cleaned);
    setDevEmail(cleaned);
  };

  const handleSignOut = () => {
    if (neonAuthUrl) {
      void signOutNeon(neonAuthUrl);
    }
    localStorage.removeItem("orbit_cloud_dev_email");
    localStorage.removeItem("orbit_cloud_jwt");
    setDevEmail("");
    setJwtToken("");
    setBootstrap(null);
  };

  const saveProviderKey = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!providerSecretInput.trim()) return;
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await fetch(
        `/api/cloud/provider-keys/${encodeURIComponent(selectedProvider)}`,
        {
          method: "PUT",
          headers: authHeaders(),
          body: JSON.stringify({ api_key: providerSecretInput.trim() }),
        },
      );
      if (!res.ok) throw new Error(`Failed to save key (${res.status})`);
      setProviderSecretInput("");
      await loadPortal();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Key save failed");
    } finally {
      setBusy(false);
    }
  };

  const deleteProviderKey = async (provider: string) => {
    setBusy(true);
    try {
      await fetch(`/api/cloud/provider-keys/${encodeURIComponent(provider)}`, {
        method: "DELETE",
        headers: authHeaders(),
      });
      await loadPortal();
    } finally {
      setBusy(false);
    }
  };

  const applyGuardrailPreset = async (mode: string, preset: string) => {
    setBusy(true);
    setErrorMsg(null);
    try {
      const capNum = Number.parseFloat(dailyCapUsd);
      const capNano = Number.isFinite(capNum) && capNum > 0
        ? Math.floor(capNum * 1_000_000_000)
        : undefined;
      const res = await fetch("/api/cloud/guardrails", {
        method: "PUT",
        headers: authHeaders(),
        body: JSON.stringify({
          pii_mode: mode,
          pii_preset: preset,
          daily_spend_cap_nano_usd: capNano,
          enforce_loop_healing: loopHealing,
        }),
      });
      if (!res.ok) throw new Error(`Failed to update guardrails (${res.status})`);
      await loadPortal();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Guardrail update failed");
    } finally {
      setBusy(false);
    }
  };

  const createApiKey = async () => {
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await fetch("/api/cloud/api-keys", {
        method: "POST",
        headers: authHeaders(),
        body: JSON.stringify({ name: "cloud-sdk-key", roles: ["operator"] }),
      });
      const data = (await res.json().catch(() => ({}))) as {
        plaintext_key?: string;
        raw_key?: string;
        message?: string;
      };
      if (!res.ok) {
        setErrorMsg(data.message ?? `Failed to generate API key (${res.status})`);
        return;
      }
      const key = data.plaintext_key ?? data.raw_key ?? null;
      if (key) {
        setFreshApiKey(key);
        setShowConnectStudio(true);
      }
      await loadPortal();
    } finally {
      setBusy(false);
    }
  };

  const revokeApiKey = async (keyId: string) => {
    setBusy(true);
    try {
      await fetch(`/api/cloud/api-keys/${encodeURIComponent(keyId)}/revoke`, {
        method: "POST",
        headers: authHeaders(),
      });
      await loadPortal();
    } finally {
      setBusy(false);
    }
  };

  const runTestCall = async () => {
    setBusy(true);
    setTestResult(null);
    try {
      const res = await fetch("/api/cloud/test-call", {
        method: "POST",
        headers: authHeaders(),
      });
      const data = (await res.json()) as { ok?: boolean; latency_ms?: number };
      setTestResult(
        data.ok
          ? `Governed check passed in ${data.latency_ms ?? 0}ms`
          : `Check returned ${res.status}`,
      );
    } finally {
      setBusy(false);
    }
  };

  const startRazorpayCheckout = async (packId: "starter_2k" | "growth_8k" | "scale_40k") => {
    setBusy(true);
    setErrorMsg(null);
    setCheckoutMsg(null);
    try {
      const orderRes = await fetch("/api/cloud/checkout/razorpay/order", {
        method: "POST",
        headers: authHeaders(),
        body: JSON.stringify({ pack_id: packId }),
      });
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
          email: billEmail || bootstrap?.email || "",
          contact: billPhone || undefined,
        },
        handler: async (resp: Record<string, string>) => {
          const vRes = await fetch("/api/cloud/checkout/razorpay/verify", {
            method: "POST",
            headers: authHeaders(),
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
  };

  const startDodoCheckout = async (packId: "starter_25" | "growth_100" | "scale_500") => {
    setBusy(true);
    setErrorMsg(null);
    setCheckoutMsg(null);
    try {
      const res = await fetch("/api/cloud/checkout/dodo/session", {
        method: "POST",
        headers: authHeaders(),
        body: JSON.stringify({ pack_id: packId }),
      });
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
      place_of_supply: billState || "21",
      supplier_snapshot_json: {
        legal_name: "ORBIT Systems",
        address: "Bhubaneswar, Odisha 751001, India",
        state_name: "Odisha",
        state_code: "21",
        gst_registered: false,
      },
      buyer_snapshot_json: {
        legal_name: billLegalEntity || billOrgName || bootstrap?.email || "Sample Customer",
        billing_email: billEmail || bootstrap?.email || "customer@example.com",
        country_code: billCountry || "IN",
        state_code: billState || "21",
        billing_address: billAddress || "India",
        gstin: billGstin || null,
      },
      line_description: "ORBIT Cloud Prepaid Execution Credits — Starter ₹2,000 Pack",
      issued_at: new Date().toISOString(),
    });
  };

  const downloadPrivacyExport = async () => {
    setBusy(true);
    setErrorMsg(null);
    setPrivacyMsg(null);
    try {
      const res = await fetch("/api/cloud/privacy/export", { headers: authHeaders() });
      if (!res.ok) throw new Error(`Export failed (${res.status})`);
      const data = (await res.json()) as { export_sha256?: string };
      const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `orbit-dpdp-export-${bootstrap?.tenant_id ?? "workspace"}.json`;
      a.click();
      URL.revokeObjectURL(url);
      setPrivacyMsg(`Downloaded DPDP export (SHA-256: ${data.export_sha256?.slice(0, 16) ?? ""}...)`);
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : "Export failed");
    } finally {
      setBusy(false);
    }
  };

  const handleWithdrawConsent = async () => {
    if (!window.confirm("Withdraw DPDP consent? This suspends agent execution and revokes active API keys while keeping read/export access.")) {
      return;
    }
    setBusy(true);
    setErrorMsg(null);
    setPrivacyMsg(null);
    try {
      const res = await fetch("/api/cloud/privacy/withdraw-consent", {
        method: "POST",
        headers: authHeaders(),
        body: JSON.stringify({ reason: "Self-serve DPDP consent withdrawal" }),
      });
      const data = (await res.json().catch(() => ({}))) as { withdrawn_at?: string; message?: string };
      if (!res.ok) throw new Error(data.message ?? `Withdrawal failed (${res.status})`);
      setPrivacyMsg(`Consent withdrawn at ${data.withdrawn_at ?? "now"}. Execution suspended & API keys revoked.`);
      await loadPortal();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : "Withdrawal failed");
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteWorkspace = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setErrorMsg(null);
    setPrivacyMsg(null);
    try {
      const res = await fetch("/api/cloud/privacy/delete-workspace", {
        method: "POST",
        headers: authHeaders(),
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
      setPrivacyMsg(
        `BYOK keys shredded, API keys revoked. Scheduled purge: ${data.scheduled_purge_at ?? "30 days"}.`,
      );
      setDeleteConfirmInput("");
      await loadPortal();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Deletion failed");
    } finally {
      setBusy(false);
    }
  };

  const sendTeamInvite = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setErrorMsg(null);
    setTeamMsg(null);
    setLatestInviteUrl(null);
    try {
      const res = await fetch("/api/cloud/team/invites", {
        method: "POST",
        headers: authHeaders(),
        body: JSON.stringify({ email: inviteEmail.trim(), role: inviteRole }),
      });
      const data = (await res.json().catch(() => ({}))) as { invite_url?: string; message?: string };
      if (!res.ok) throw new Error(data.message ?? `Invite failed (${res.status})`);
      setLatestInviteUrl(data.invite_url ?? null);
      setInviteEmail("");
      setTeamMsg("Team invite created.");
      await loadPortal();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Invite failed");
    } finally {
      setBusy(false);
    }
  };

  const revokeInvite = async (inviteId: string) => {
    setBusy(true);
    try {
      await fetch(`/api/cloud/team/invites/${encodeURIComponent(inviteId)}/revoke`, {
        method: "POST",
        headers: authHeaders(),
      });
      await loadPortal();
    } finally {
      setBusy(false);
    }
  };

  const removeMember = async (memberId: string) => {
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await fetch(`/api/cloud/team/members/${encodeURIComponent(memberId)}`, {
        method: "DELETE",
        headers: authHeaders(),
      });
      if (!res.ok) {
        const err = (await res.json().catch(() => ({}))) as { message?: string };
        throw new Error(err.message ?? `Remove failed (${res.status})`);
      }
      await loadPortal();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Remove failed");
    } finally {
      setBusy(false);
    }
  };

  const completeOnboarding = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!onboardConsent && !signupConsent) {
      setErrorMsg("Please accept the DPDP Terms & Privacy consent checkbox to continue.");
      return;
    }
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await fetch("/api/cloud/profile", {
        method: "PUT",
        headers: authHeaders(),
        body: JSON.stringify({
          account_type: onboardAccountType,
          workspace_name: onboardWorkspaceName.trim() || "My Workspace",
          workspace_slug:
            onboardAccountType === "organization" && onboardSlug.trim()
              ? onboardSlug.trim().toLowerCase()
              : undefined,
          organization_name:
            onboardAccountType === "organization" ? onboardOrgName.trim() : undefined,
          role_title: onboardAccountType === "organization" ? onboardRole : undefined,
          team_size: onboardAccountType === "organization" ? onboardTeamSize : "solo",
          compliance_preset: onboardPreset,
          apply_compliance_preset: true,
          onboarding_completed: true,
          consent_accepted: true,
          consent_version: "2026-12-v1",
          notice_purposes: [
            "account_authentication",
            "agent_execution_telemetry",
            "billing_and_security_audit",
          ],
        }),
      });
      if (!res.ok) {
        const err = (await res.json().catch(() => ({}))) as { message?: string };
        throw new Error(err.message ?? `Onboarding failed (${res.status})`);
      }
      await loadPortal();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Onboarding failed");
    } finally {
      setBusy(false);
    }
  };

  const saveBillingProfile = async (e: React.FormEvent) => {
    e.preventDefault();
    const normGstin = billGstin.trim().toUpperCase();
    if (normGstin && !GSTIN_REGEX.test(normGstin)) {
      setErrorMsg("Invalid GSTIN format (must be 15 chars, e.g. 21ABCDE1234F1Z5).");
      return;
    }
    setBusy(true);
    setErrorMsg(null);
    setBillSavedMsg(null);
    try {
      const res = await fetch("/api/cloud/profile", {
        method: "PUT",
        headers: authHeaders(),
        body: JSON.stringify({
          account_type: billAccountType,
          organization_name:
            billAccountType === "organization" ? billOrgName.trim() : undefined,
          billing: {
            country_code: billCountry.trim().toUpperCase() || "IN",
            state_code: billState.trim() || undefined,
            legal_entity_name: billLegalEntity.trim() || undefined,
            gstin: normGstin || undefined,
            billing_email: billEmail.trim() || undefined,
            billing_address: billAddress.trim() || undefined,
            phone: billPhone.trim() || undefined,
          },
        }),
      });
      if (!res.ok) {
        const err = (await res.json().catch(() => ({}))) as { message?: string };
        throw new Error(err.message ?? `Failed to save billing profile (${res.status})`);
      }
      setBillSavedMsg("Billing & GST profile saved.");
      await loadPortal();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Billing profile save failed");
    } finally {
      setBusy(false);
    }
  };

  if (!jwtToken && !devEmail) {
    if (!showAuth) {
      if (showDocs) {
        return (
          <OrbitCloudDocs
            siteBaseUrl={SITE_BASE}
            onBackHome={() => setShowDocs(false)}
            onOpenAuth={() => {
              setShowDocs(false);
              setShowAuth(true);
            }}
          />
        );
      }
      return (
        <OrbitCloudLanding
          siteBaseUrl={SITE_BASE}
          onOpenAuth={() => setShowAuth(true)}
          onOpenDocs={() => setShowDocs(true)}
        />
      );
    }
    return (
      <OrbitAuthPage
        neonAuthUrl={neonAuthUrl}
        siteBaseUrl={SITE_BASE}
        signupConsent={signupConsent}
        onConsentChange={setSignupConsent}
        onAuthenticated={handleNeonAuthenticated}
        onDevSignIn={handleDevSignIn}
        onBack={() => setShowAuth(false)}
      />
    );
  }

  if (bootstrap && !bootstrap.onboarding_completed) {
    const emailDomain = (bootstrap.email.split("@")[1] ?? "").toLowerCase();
    const isPersonalEmail = PERSONAL_EMAIL_DOMAINS.includes(emailDomain);
    return (
      <div style={{ minHeight: "100svh", background: "var(--bg-paper)" }}>
        <div className="alpine-login-mobile-strip" style={{ display: "flex", height: 76 }}>
          <img src="/assets/alpine-login.jpg" alt="" />
          <span>ORBIT CLOUD // STAGE 2 WORKSPACE ONBOARDING</span>
        </div>
        <div style={{ maxWidth: 620, margin: "0 auto", padding: "32px 20px" }}>
          <div className="onboarding-stepper" aria-label="Onboarding progress">
            <div className="onboarding-step is-done">01 Auth &#10003;</div>
            <div className="onboarding-step is-active">02 Workspace</div>
            <div className="onboarding-step">03 API Key</div>
          </div>
          <div className="card">
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10, gap: 8, flexWrap: "wrap" }}>
              <h1 style={{ margin: 0, fontSize: 20, fontWeight: 700 }}>15-Second Workspace Setup</h1>
              <button className="btn btn-sm" onClick={handleSignOut}>Sign out</button>
            </div>
            <p style={{ margin: "0 0 14px", fontSize: 13.5, color: "var(--text-secondary)" }}>
              Choose how you&apos;re using ORBIT. You can upgrade Individual → Organization anytime without changing your tenant ID, keys, or credits.
            </p>
            {errorMsg ? (
              <div className="card-white" style={{ borderColor: "var(--danger)", background: "#FEF2F2", color: "#991B1B", marginBottom: 12, fontSize: 13 }}>
                {errorMsg}
              </div>
            ) : null}
          <form onSubmit={completeOnboarding} style={{ display: "grid", gap: 12 }}>
            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
              <button
                type="button"
                className={`btn ${onboardAccountType === "individual" ? "btn-primary" : ""}`}
                style={{ justifyContent: "center", padding: 12 }}
                onClick={() => setOnboardAccountType("individual")}
              >
                Individual (Solo / Dev)
              </button>
              <button
                type="button"
                className={`btn ${onboardAccountType === "organization" ? "btn-primary" : ""}`}
                style={{ justifyContent: "center", padding: 12 }}
                onClick={() => setOnboardAccountType("organization")}
              >
                Organization (Startup / Team)
              </button>
            </div>

            <div>
              <label style={{ fontSize: 12, color: "var(--text-secondary)" }}>Workspace Name</label>
              <input
                className="input"
                required
                value={onboardWorkspaceName}
                onChange={(e) => setOnboardWorkspaceName(e.target.value)}
                placeholder="My Workspace"
              />
            </div>

            {onboardAccountType === "organization" ? (
              <>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
                  <div>
                    <label style={{ fontSize: 12, color: "var(--text-secondary)" }}>Organization / Company Name</label>
                    <input
                      className="input"
                      required
                      value={onboardOrgName}
                      onChange={(e) => {
                        const v = e.target.value;
                        setOnboardOrgName(v);
                        setOnboardSlug(
                          v
                            .toLowerCase()
                            .replace(/[^a-z0-9]+/g, "-")
                            .replace(/^-|-$/g, "")
                            .slice(0, 48),
                        );
                      }}
                      placeholder="Acme FinTech Pvt Ltd"
                    />
                  </div>
                  <div>
                    <label style={{ fontSize: 12, color: "var(--text-secondary)" }}>Workspace Slug</label>
                    <input
                      className="input mono"
                      value={onboardSlug}
                      onChange={(e) => setOnboardSlug(e.target.value)}
                      placeholder="acme-fintech"
                    />
                  </div>
                </div>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
                  <select className="input" value={onboardRole} onChange={(e) => setOnboardRole(e.target.value)}>
                    <option value="founder">Founder / CEO</option>
                    <option value="cto">CTO / VP Engineering</option>
                    <option value="engineer">Staff / AI Engineer</option>
                    <option value="security">Security / Compliance</option>
                  </select>
                  <select className="input" value={onboardTeamSize} onChange={(e) => setOnboardTeamSize(e.target.value)}>
                    <option value="2-10">2-10</option>
                    <option value="11-50">11-50</option>
                    <option value="51-200">51-200</option>
                    <option value="200+">200+</option>
                  </select>
                </div>
                {isPersonalEmail ? (
                  <div style={{ fontSize: 12, color: "#92400E", background: "#FFFBEB", border: "1px solid #FDE68A", borderRadius: 6, padding: "6px 10px" }}>
                    You can add a company billing email later for GST invoices.
                  </div>
                ) : null}
              </>
            ) : null}

            <div>
              <label style={{ fontSize: 12, color: "var(--text-secondary)" }}>Default Compliance Preset</label>
              <select className="input" value={onboardPreset} onChange={(e) => setOnboardPreset(e.target.value)}>
                <option value="dpdp">India DPDP</option>
                <option value="gdpr">EU GDPR</option>
                <option value="hipaa">US HIPAA</option>
                <option value="standard">Standard</option>
              </select>
            </div>

            {!signupConsent ? (
              <label style={{ display: "flex", gap: 8, fontSize: 12, color: "var(--text-secondary)", cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={onboardConsent}
                  onChange={(e) => setOnboardConsent(e.target.checked)}
                />
                <span>
                  <strong>DPDP Notice (v2026-12-v1):</strong> Data collected: name, email,
                  workspace profile &amp; execution telemetry. Purposes: authentication, governed
                  agent execution, billing &amp; 1-year security audit. I agree to ORBIT&apos;s{" "}
                  <a
                    href={`${SITE_BASE}/terms/`}
                    target="_blank"
                    rel="noopener noreferrer"
                    style={{ color: "var(--accent-primary)", textDecoration: "underline" }}
                  >
                    Terms of Service
                  </a>{" "}
                  and{" "}
                  <a
                    href={`${SITE_BASE}/privacy/`}
                    target="_blank"
                    rel="noopener noreferrer"
                    style={{ color: "var(--accent-primary)", textDecoration: "underline" }}
                  >
                    Privacy Policy
                  </a>
                  .
                </span>
              </label>
            ) : null}

            <button className="btn btn-primary" type="submit" disabled={busy} style={{ justifyContent: "center" }}>
              {busy ? "Saving..." : "Complete Setup & Enter Portal"}
            </button>
          </form>
          </div>
        </div>
      </div>
    );
  }

  const keys = bootstrap?.provider_keys?.keys ?? [];
  const apiUrl = `${bootstrap?.orbit_api_base_url ?? "https://api.orbit.dev"}/v1`;
  const sampleKey = freshApiKey ?? "orb_live_your_generated_key";
  const snippet =
    sdkTab === "python"
      ? `from openai import OpenAI\n\nclient = OpenAI(\n    base_url="${apiUrl}",\n    api_key="${sampleKey}",\n)`
      : sdkTab === "typescript"
        ? `import OpenAI from "openai";\n\nconst client = new OpenAI({\n  baseURL: "${apiUrl}",\n  apiKey: "${sampleKey}",\n});`
        : `curl ${apiUrl}/chat/completions \\\n  -H "Authorization: Bearer ${sampleKey}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"Hello"}]}'`;

  return (
    <div className="cloud-portal-shell">
      <aside className="cloud-sidebar" aria-label="Workspace navigation">
        <div>
          <div className="cloud-sidebar-brand">
            <div className="mono" style={{ fontSize: 10, letterSpacing: "0.14em", color: "var(--ink-muted)" }}>
              ORBIT CLOUD // V1.0.0
            </div>
            <div style={{ fontSize: 17, fontWeight: 700, marginTop: 2 }}>Control Plane</div>
            <div className="mono" style={{ fontSize: 11, color: "var(--ink-muted)", marginTop: 4, overflowWrap: "anywhere" }}>
              {bootstrap?.tenant_id ?? "..."}
            </div>
            <div className="mono" style={{ fontSize: 11, color: "var(--text-secondary)", overflowWrap: "anywhere" }}>
              {bootstrap?.email ?? devEmail}
            </div>
            {workspaces.length > 1 ? (
              <select
                className="input mono"
                style={{ padding: "4px 8px", fontSize: 11, marginTop: 8, minHeight: 36 }}
                value={activeWorkspace || bootstrap?.tenant_id || ""}
                onChange={(e) => setActiveWorkspace(e.target.value)}
              >
                {workspaces.map((w) => (
                  <option key={w.tenant_id} value={w.tenant_id}>
                    {w.is_personal ? `Personal (${w.tenant_id})` : `${w.tenant_id} (${w.role})`}
                  </option>
                ))}
              </select>
            ) : null}
          </div>

          <nav className="cloud-sidebar-nav" aria-label="Primary portal sections">
            <button type="button" className={`cloud-nav-btn ${tab === "onboarding" ? "is-active" : ""}`} onClick={() => setTab("onboarding")}>
              <Terminal size={15} strokeWidth={1.5} /> 60s Setup &amp; MCP
            </button>
            <button type="button" className={`cloud-nav-btn ${tab === "wallet" ? "is-active" : ""}`} onClick={() => setTab("wallet")}>
              <CreditCard size={15} strokeWidth={1.5} /> Credits ({formatUsd(bootstrap?.credits?.balance_nano_usd)})
            </button>
            <button type="button" className={`cloud-nav-btn ${tab === "keys" ? "is-active" : ""}`} onClick={() => setTab("keys")}>
              <KeyRound size={15} strokeWidth={1.5} /> API Keys &amp; Privacy
            </button>
          </nav>
        </div>

        <div style={{ display: "grid", gap: 6 }}>
          <a href={`${SITE_BASE}/docs/`} target="_blank" rel="noopener noreferrer" className="btn btn-sm" style={{ justifyContent: "flex-start" }}>
            Docs &amp; Quickstart
          </a>
          <a href={`${SITE_BASE}/docs/errors/`} target="_blank" rel="noopener noreferrer" className="btn btn-sm" style={{ justifyContent: "flex-start" }}>
            Error Guide
          </a>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap", padding: "4px 6px", fontSize: 11, color: "var(--ink-muted)" }}>
            <a href={`${SITE_BASE}/pricing/`} target="_blank" rel="noopener noreferrer" style={{ color: "inherit" }}>Pricing</a>
            <a href={`${SITE_BASE}/status/`} target="_blank" rel="noopener noreferrer" style={{ color: "inherit" }}>Status</a>
            <a href={`${SITE_BASE}/terms/`} target="_blank" rel="noopener noreferrer" style={{ color: "inherit" }}>Terms</a>
            <a href={`${SITE_BASE}/privacy/`} target="_blank" rel="noopener noreferrer" style={{ color: "inherit" }}>Privacy</a>
            <a href={`${SITE_BASE}/refund-policy/`} target="_blank" rel="noopener noreferrer" style={{ color: "inherit" }}>Refunds</a>
          </div>
          <button type="button" className="btn btn-sm" style={{ justifyContent: "flex-start" }} onClick={handleSignOut}>
            Sign out
          </button>
        </div>
      </aside>

      <div style={{ minWidth: 0 }}>
        <header className="cloud-mobile-topbar">
          <div style={{ minWidth: 0 }}>
            <div style={{ fontSize: 15, fontWeight: 700 }}>ORBIT Cloud</div>
            <div className="mono" style={{ fontSize: 11, color: "var(--ink-muted)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {bootstrap?.tenant_id ?? "..."}
            </div>
          </div>
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <span className="badge">{formatUsd(bootstrap?.credits?.balance_nano_usd)}</span>
            <button type="button" className="btn btn-sm" onClick={handleSignOut}>Sign out</button>
          </div>
        </header>

        <main className="cloud-main-content">
          {errorMsg ? (
            <div className="card-white" style={{ borderColor: "var(--danger)", background: "#FEF2F2", color: "#991B1B", marginBottom: 16, fontSize: 13 }}>
              {errorMsg}
            </div>
          ) : null}

      {tab === "onboarding" ? (
        <div style={{ display: "grid", gap: 16 }}>
          {activation ? (
            <section className="card" style={{ display: "grid", gap: 10 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                <div style={{ fontSize: 14, fontWeight: 600 }}>
                  Workspace Activation Checklist ({activation.completed_steps}/{activation.total_steps})
                </div>
                <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                  {activation.first_governed_request_received ? (
                    <span className="mono" style={{ fontSize: 11, color: "var(--status-ok)", fontWeight: 600 }}>
                      First governed request verified
                    </span>
                  ) : (
                    <button type="button" className="btn btn-primary" onClick={() => void runTestCall()} disabled={busy}>
                      <Play size={13} /> Run Test Call
                    </button>
                  )}
                </div>
              </div>
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(170px, 1fr))", gap: 8, fontSize: 12 }}>
                {[
                  { label: "1. Workspace Setup", ok: activation.onboarding_completed },
                  { label: "2. BYOK Provider Key", ok: activation.byok_configured },
                  { label: "3. Guardrails Policy", ok: activation.guardrails_configured },
                  { label: "4. Mint orb_... API Key", ok: activation.api_key_minted },
                  { label: "5. First Governed Call", ok: activation.first_governed_request_received },
                ].map((step) => (
                  <div
                    key={step.label}
                    style={{
                      padding: "8px 10px",
                      borderRadius: 6,
                      border: `1px solid ${step.ok ? "#A7F3D0" : "var(--border-hairline)"}`,
                      background: step.ok ? "#ECFDF5" : "var(--bg-paper)",
                      color: step.ok ? "var(--status-ok)" : "var(--text-secondary)",
                    }}
                  >
                    {step.ok ? "✓ " : "○ "}
                    {step.label}
                  </div>
                ))}
              </div>
              {apiKeys.filter((k) => !k.revoked_at).length === 0 ? (
                <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap", paddingTop: 4 }}>
                  <button type="button" className="btn btn-primary" onClick={() => void createApiKey()} disabled={busy}>
                    <KeyRound size={14} /> Generate My Unique ORBIT API Key
                  </button>
                  <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                    Mints your scoped <code>orb_...</code> key and opens the AI / MCP Setup Studio.
                  </span>
                </div>
              ) : (
                <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap", paddingTop: 4 }}>
                  <button type="button" className="btn" onClick={() => setShowConnectStudio((v) => !v)}>
                    <Terminal size={13} /> {showConnectStudio ? "Hide AI / MCP Setup Studio" : "Open AI / MCP Setup Studio"}
                  </button>
                </div>
              )}
            </section>
          ) : null}
          {showConnectStudio ? (
            <ConnectOrbitPanel
              apiBaseUrl={bootstrap?.orbit_api_base_url ?? ""}
              portalOrigin={window.location.origin}
              siteBaseUrl={SITE_BASE}
              freshApiKey={freshApiKey}
              onDismissKey={() => setFreshApiKey(null)}
              onClose={() => setShowConnectStudio(false)}
            />
          ) : null}
          <section className="card">
            <h2 style={{ margin: "0 0 8px", fontSize: 15 }}>1. Connect BYOK Provider Key (AES-256-GCM)</h2>
            <p style={{ margin: "0 0 12px", fontSize: 13, color: "var(--text-secondary)" }}>
              Keys are encrypted with per-tenant AAD and never echoed back.
            </p>
            <form onSubmit={saveProviderKey} style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <select
                className="input"
                style={{ width: 160 }}
                value={selectedProvider}
                onChange={(e) => setSelectedProvider(e.target.value)}
              >
                {PROVIDERS.map((p) => (
                  <option key={p} value={p}>{p}</option>
                ))}
              </select>
              <input
                className="input"
                style={{ flex: 1, minWidth: 240 }}
                type="password"
                placeholder="sk-... / nvapi-... / sk-ant-..."
                value={providerSecretInput}
                onChange={(e) => setProviderSecretInput(e.target.value)}
              />
              <button className="btn btn-primary" type="submit" disabled={busy}>Save Encrypted Key</button>
            </form>
            {keys.length > 0 ? (
              <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginTop: 12 }}>
                {keys.map((k) => (
                  <div
                    key={k.provider}
                    className="mono"
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 8,
                      background: "var(--bg-canvas)",
                      border: "1px solid var(--border-hairline)",
                      borderRadius: 6,
                      padding: "4px 10px",
                      fontSize: 12,
                    }}
                  >
                    <span>{k.provider}: {k.key_hint}</span>
                    <button
                      onClick={() => deleteProviderKey(k.provider)}
                      style={{ background: "none", border: "none", color: "var(--ink-muted)", cursor: "pointer", padding: 0 }}
                      aria-label={`Delete ${k.provider}`}
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                ))}
              </div>
            ) : null}
          </section>

          <section className="card">
            <h2 style={{ margin: "0 0 8px", fontSize: 15 }}>2. Activate Dynamic PII &amp; Spend Guardrails</h2>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginBottom: 12 }}>
              <button className="btn" onClick={() => applyGuardrailPreset("mask", "dpdp")} disabled={busy}>
                <ShieldCheck size={14} /> India DPDP
              </button>
              <button className="btn" onClick={() => applyGuardrailPreset("mask", "gdpr")} disabled={busy}>
                <ShieldCheck size={14} /> EU GDPR
              </button>
              <button className="btn" onClick={() => applyGuardrailPreset("mask", "hipaa")} disabled={busy}>
                <ShieldCheck size={14} /> US HIPAA
              </button>
              <button className="btn" onClick={() => applyGuardrailPreset("mask", "all")} disabled={busy}>
                <ShieldCheck size={14} /> Strict All
              </button>
            </div>
            <div style={{ display: "flex", gap: 16, flexWrap: "wrap", alignItems: "center", fontSize: 13 }}>
              <label style={{ display: "flex", alignItems: "center", gap: 8 }}>
                Daily Cap (USD):
                <input
                  className="input mono"
                  style={{ width: 96 }}
                  value={dailyCapUsd}
                  onChange={(e) => setDailyCapUsd(e.target.value)}
                />
              </label>
              <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <input
                  type="checkbox"
                  checked={loopHealing}
                  onChange={(e) => setLoopHealing(e.target.checked)}
                />
                Enforce 4-Tier Loop Self-Healing
              </label>
              <span className="mono" style={{ color: "var(--text-secondary)" }}>
                active: {bootstrap?.guardrails?.pii_mode ?? "off"} / {bootstrap?.guardrails?.pii_preset ?? "default"}
              </span>
            </div>
          </section>

          <section className="card">
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
              <h2 style={{ margin: 0, fontSize: 15 }}>3. Swap 2 Lines &amp; Verify</h2>
              <div style={{ display: "flex", gap: 6 }}>
                {(["python", "typescript", "curl"] as SdkTab[]).map((t) => (
                  <button key={t} className={`btn ${sdkTab === t ? "btn-primary" : ""}`} onClick={() => setSdkTab(t)}>
                    {t}
                  </button>
                ))}
              </div>
            </div>
            <pre
              className="mono"
              style={{
                background: "var(--bg-alpine-night)",
                color: "var(--ink-ivory)",
                border: "1px solid #1E2430",
                borderRadius: 8,
                padding: 14,
                fontSize: 12,
                overflowX: "auto",
              }}
            >
              {snippet}
            </pre>
            <div style={{ display: "flex", gap: 10, alignItems: "center", marginTop: 10 }}>
              <button className="btn btn-primary" onClick={runTestCall} disabled={busy}>
                <Play size={14} /> Run Governed Test Call
              </button>
              {testResult ? (
                <span className="mono" style={{ color: "var(--status-ok)", fontSize: 12, display: "inline-flex", alignItems: "center", gap: 6 }}>
                  <CheckCircle2 size={14} /> {testResult}
                </span>
              ) : null}
            </div>
          </section>
        </div>
      ) : null}

      {tab === "wallet" ? (
        <div style={{ display: "grid", gap: 16 }}>
          <section className="card" style={{ display: "grid", gap: 12 }}>
            <div style={{ display: "flex", justifyContent: "space-between", flexWrap: "wrap", gap: 12 }}>
              <div>
                <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>PREPAID CREDIT BALANCE</div>
                <div className="mono" style={{ fontSize: 28, fontWeight: 600 }}>
                  {formatUsd(bootstrap?.credits?.balance_nano_usd)}
                </div>
                <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 4 }}>
                  Hard stop at $0.00 (`402 TENANT_CREDITS_EXHAUSTED`) · Zero hidden markup
                </div>
              </div>
              <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                <button
                  type="button"
                  className={`btn ${checkoutTab === "inr" ? "btn-primary" : ""}`}
                  onClick={() => setCheckoutTab("inr")}
                >
                  India (INR · Razorpay)
                </button>
                <button
                  type="button"
                  className={`btn ${checkoutTab === "usd" ? "btn-primary" : ""}`}
                  onClick={() => setCheckoutTab("usd")}
                >
                  Global (USD · Dodo MoR)
                </button>
              </div>
            </div>

            {checkoutMsg ? (
              <div style={{ padding: 10, borderRadius: 8, background: "#ECFDF5", border: "1px solid #A7F3D0", color: "var(--status-ok)", fontSize: 12.5 }}>
                {checkoutMsg}
              </div>
            ) : null}

            {checkoutTab === "inr" ? (
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(190px, 1fr))", gap: 10 }}>
                {[
                  { id: "starter_2k" as const, label: "Starter ₹2,000", desc: "UPI / Cards / Netbanking" },
                  { id: "growth_8k" as const, label: "Growth ₹8,000", desc: "Production workloads" },
                  { id: "scale_40k" as const, label: "Scale ₹40,000", desc: "High-volume swarms" },
                ].map((pack) => (
                  <button
                    key={pack.id}
                    type="button"
                    disabled={busy}
                    className="btn btn-primary"
                    style={{ justifyContent: "space-between", padding: "12px 14px", textAlign: "left" }}
                    onClick={() => void startRazorpayCheckout(pack.id)}
                  >
                    <span>
                      <div style={{ fontWeight: 600 }}>{pack.label}</div>
                      <div style={{ fontSize: 11, opacity: 0.85 }}>{pack.desc}</div>
                    </span>
                    <CreditCard size={15} />
                  </button>
                ))}
              </div>
            ) : (
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(190px, 1fr))", gap: 10 }}>
                {[
                  { id: "starter_25" as const, label: "Starter $25", desc: "25.00 USD Credits · MoR VAT" },
                  { id: "growth_100" as const, label: "Growth $100", desc: "100.00 USD Credits · MoR VAT" },
                  { id: "scale_500" as const, label: "Scale $500", desc: "500.00 USD Credits · MoR VAT" },
                ].map((pack) => (
                  <button
                    key={pack.id}
                    type="button"
                    disabled={busy}
                    className="btn btn-primary"
                    style={{ justifyContent: "space-between", padding: "12px 14px", textAlign: "left" }}
                    onClick={() => void startDodoCheckout(pack.id)}
                  >
                    <span>
                      <div style={{ fontWeight: 600 }}>{pack.label}</div>
                      <div style={{ fontSize: 11, opacity: 0.85 }}>{pack.desc}</div>
                    </span>
                    <CreditCard size={15} />
                  </button>
                ))}
              </div>
            )}
          </section>

          <section className="card" style={{ display: "grid", gap: 10 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
              <h3 style={{ margin: 0, fontSize: 14 }}>Invoices &amp; CGST Rule 46 Tax Receipts ({invoices.length})</h3>
              <button type="button" className="btn" onClick={openSampleKycInvoice}>
                Preview Sample Invoice (KYC)
              </button>
            </div>
            {invoices.length === 0 ? (
              <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                No finalized invoices yet. Sequential Rule 46 invoices (`ORB/26-27/XXXX`) appear here immediately after payment webhook settlement.
              </div>
            ) : (
              <div style={{ overflowX: "auto" }}>
                <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 12 }}>
                  <thead>
                    <tr style={{ textAlign: "left", color: "var(--text-secondary)", borderBottom: "1px solid var(--border-hairline)" }}>
                      <th style={{ padding: "6px 8px" }}>Invoice #</th>
                      <th style={{ padding: "6px 8px" }}>Kind</th>
                      <th style={{ padding: "6px 8px" }}>Total</th>
                      <th style={{ padding: "6px 8px" }}>Credits</th>
                      <th style={{ padding: "6px 8px" }}>Issued</th>
                      <th style={{ padding: "6px 8px" }}></th>
                    </tr>
                  </thead>
                  <tbody>
                    {invoices.map((inv) => (
                      <tr key={inv.invoice_id} style={{ borderBottom: "1px solid var(--border-hairline)" }}>
                        <td className="mono" style={{ padding: "6px 8px" }}>{inv.invoice_number}</td>
                        <td className="mono" style={{ padding: "6px 8px" }}>{inv.document_kind}</td>
                        <td className="mono" style={{ padding: "6px 8px" }}>{fmtMoney(inv.total_minor_units, inv.currency)}</td>
                        <td className="mono" style={{ padding: "6px 8px" }}>{formatUsd(inv.credited_nano_usd)}</td>
                        <td className="mono" style={{ padding: "6px 8px" }}>{inv.issued_at.slice(0, 10)}</td>
                        <td style={{ padding: "6px 8px" }}>
                          <button type="button" className="btn" onClick={() => setSelectedInvoice(inv)}>
                            View / Print
                          </button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>

          <section className="card">
            <h3 style={{ margin: "0 0 10px", fontSize: 14 }}>Transparent Loss-Proof Rate Card</h3>
            <div className="mono" style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))", gap: 10, fontSize: 12 }}>
              <div>Gateway Call: $0.50 / 1,000</div>
              <div>Durable Step: $1.50 / 1,000</div>
              <div>Security / PII Check: $2.50 / 1,000</div>
              <div>Sandbox Exec: $0.001 + $0.00005 / vCPU-s</div>
              <div>Artifact / DB Storage: $0.15 / GB-mo</div>
            </div>
          </section>

          <section className="card" style={{ borderColor: "var(--border-strong)" }}>
            <div style={{ fontSize: 14, fontWeight: 600 }}>Need Air-Gapped Self-Hosted VPC?</div>
            <div style={{ fontSize: 13, color: "var(--text-secondary)", marginTop: 4 }}>
              Run ORBIT inside your own AWS/GCP/on-prem VPC with offline Ed25519 commercial licensing (`orbitd --features commercial`).
            </div>
          </section>

          <section className="card">
            <h3 style={{ margin: "0 0 8px", fontSize: 14 }}>Billing &amp; GST Profile</h3>
            {billAccountType === "individual" ? (
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 12, padding: 10, borderRadius: 8, background: "var(--bg-paper)", border: "1px solid var(--border-hairline)", fontSize: 12, gap: 8, flexWrap: "wrap" }}>
                <span>Individual workspace — upgrade to Organization anytime; tenant ID, BYOK keys, API keys &amp; credits stay untouched.</span>
                <button
                  type="button"
                  className="btn"
                  onClick={() => setBillAccountType("organization")}
                >
                  Upgrade to Organization
                </button>
              </div>
            ) : null}
            <form onSubmit={saveBillingProfile} style={{ display: "grid", gap: 10 }}>
              {billAccountType === "organization" ? (
                <div>
                  <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Organization Name</label>
                  <input className="input" required value={billOrgName} onChange={(e) => setBillOrgName(e.target.value)} placeholder="Acme FinTech Pvt Ltd" />
                </div>
              ) : null}
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))", gap: 10 }}>
                <div>
                  <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Country (ISO-2)</label>
                  <input className="input mono" value={billCountry} onChange={(e) => setBillCountry(e.target.value)} placeholder="IN" />
                </div>
                <div>
                  <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>State / Place of Supply</label>
                  <input className="input" value={billState} onChange={(e) => setBillState(e.target.value)} placeholder="Odisha / 21" />
                </div>
                <div>
                  <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Legal Entity Name</label>
                  <input className="input" value={billLegalEntity} onChange={(e) => setBillLegalEntity(e.target.value)} placeholder="Acme FinTech Pvt Ltd" />
                </div>
              </div>
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))", gap: 10 }}>
                <div>
                  <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                    15-Char GSTIN (Optional for unregistered startups; required for GST Input Tax Credit)
                  </label>
                  <input className="input mono" value={billGstin} onChange={(e) => setBillGstin(e.target.value)} placeholder="21ABCDE1234F1Z5" />
                </div>
                <div>
                  <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Billing Email</label>
                  <input className="input" type="email" value={billEmail} onChange={(e) => setBillEmail(e.target.value)} placeholder="billing@company.com" />
                </div>
                <div>
                  <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Phone (Razorpay prefill)</label>
                  <input className="input mono" value={billPhone} onChange={(e) => setBillPhone(e.target.value)} placeholder="+91..." />
                </div>
              </div>
              <div>
                <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Billing Address</label>
                <input className="input" value={billAddress} onChange={(e) => setBillAddress(e.target.value)} placeholder="Street, City, PIN" />
              </div>
              <div style={{ display: "flex", gap: 10, alignItems: "center" }}>
                <button className="btn btn-primary" type="submit" disabled={busy}>Save Billing &amp; GST Profile</button>
                {billSavedMsg ? <span style={{ fontSize: 12, color: "var(--status-ok)", fontWeight: 600 }}>{billSavedMsg}</span> : null}
              </div>
            </form>
          </section>

          <section className="card" style={{ display: "grid", gap: 12 }}>
            <h3 style={{ margin: 0, fontSize: 14 }}>Team &amp; Organization RBAC Invites</h3>
            {teamMsg ? (
              <div style={{ padding: 8, borderRadius: 6, background: "#ECFDF5", border: "1px solid #A7F3D0", color: "var(--status-ok)", fontSize: 12.5 }}>
                {teamMsg}
              </div>
            ) : null}
            {bootstrap?.profile?.account_type !== "organization" ? (
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", fontSize: 12, color: "var(--text-secondary)", flexWrap: "wrap", gap: 8 }}>
                <span>Upgrade to Organization to invite teammates with scoped RBAC roles (`Admin`, `Operator`, `Developer`, `Viewer`).</span>
                <button type="button" className="btn" onClick={() => setBillAccountType("organization")}>
                  Upgrade to Organization
                </button>
              </div>
            ) : (
              <div style={{ display: "grid", gap: 10 }}>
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
                  <select className="input" style={{ width: 140 }} value={inviteRole} onChange={(e) => setInviteRole(e.target.value)}>
                    <option value="developer">Developer</option>
                    <option value="operator">Operator</option>
                    <option value="viewer">Viewer</option>
                    <option value="admin">Admin</option>
                  </select>
                  <button className="btn btn-primary" type="submit" disabled={busy}>Send Invite</button>
                </form>
                {latestInviteUrl ? (
                  <div className="mono" style={{ padding: 10, borderRadius: 6, background: "var(--bg-alpine-night)", color: "var(--ink-ivory)", border: "1px solid #1E2430", fontSize: 11.5, display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <span style={{ overflowWrap: "anywhere" }}>One-time invite link: {latestInviteUrl}</span>
                    <button type="button" className="btn" onClick={() => void navigator.clipboard?.writeText(latestInviteUrl)}>
                      Copy
                    </button>
                  </div>
                ) : null}
                {members.length > 0 ? (
                  <div style={{ fontSize: 12 }}>
                    <strong>Active Members ({members.length})</strong>
                    <div style={{ display: "grid", gap: 4, marginTop: 4 }}>
                      {members.map((m) => (
                        <div key={m.member_id} style={{ display: "flex", justifyContent: "space-between", alignItems: "center", padding: "4px 0", borderBottom: "1px solid var(--border-hairline)" }}>
                          <span className="mono">{m.email} · {m.role}</span>
                          <button type="button" className="btn" onClick={() => void removeMember(m.member_id)} disabled={busy}>Remove</button>
                        </div>
                      ))}
                    </div>
                  </div>
                ) : null}
                {invites.length > 0 ? (
                  <div style={{ fontSize: 12 }}>
                    <strong>Invites ({invites.length})</strong>
                    <div style={{ display: "grid", gap: 4, marginTop: 4 }}>
                      {invites.map((iv) => (
                        <div key={iv.invite_id} style={{ display: "flex", justifyContent: "space-between", alignItems: "center", padding: "4px 0", borderBottom: "1px solid var(--border-hairline)" }}>
                          <span className="mono">{iv.email} · {iv.role} · {iv.status}</span>
                          {iv.status === "pending" ? (
                            <button type="button" className="btn" onClick={() => void revokeInvite(iv.invite_id)} disabled={busy}>Revoke</button>
                          ) : null}
                        </div>
                      ))}
                    </div>
                  </div>
                ) : null}
              </div>
            )}
          </section>

          <section className="card" style={{ display: "grid", gap: 12 }}>
            <h3 style={{ margin: 0, fontSize: 14 }}>Privacy &amp; Data Rights (DPDP Act / GDPR)</h3>
            {privacyMsg ? (
              <div style={{ padding: 10, borderRadius: 8, background: "#ECFDF5", border: "1px solid #A7F3D0", color: "var(--status-ok)", fontSize: 12.5 }}>
                {privacyMsg}
              </div>
            ) : null}
            <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
              <button type="button" className="btn" onClick={() => void downloadPrivacyExport()} disabled={busy}>
                Download My Data (JSON)
              </button>
              <button type="button" className="btn" onClick={() => void handleWithdrawConsent()} disabled={busy}>
                Withdraw DPDP Consent
              </button>
            </div>
            <form
              onSubmit={handleDeleteWorkspace}
              style={{
                borderTop: "1px solid #FECACA",
                paddingTop: 12,
                display: "grid",
                gap: 8,
              }}
            >
              <div style={{ fontSize: 12, color: "#991B1B", fontWeight: 600 }}>
                Danger Zone — Delete Workspace (Immediate BYOK Shredding + 30-Day Purge)
              </div>
              <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                Cancels active tasks, revokes all <span className="mono">orb_...</span> keys, shreds encrypted BYOK keys immediately, and retains statutory tax invoices for 8 years. Type{" "}
                <span className="mono">{bootstrap?.profile?.workspace_slug || bootstrap?.tenant_id}</span> to confirm:
              </div>
              <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                <input
                  className="input mono"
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
          </section>

          <section className="card">
            <h3 style={{ margin: "0 0 10px", fontSize: 14 }}>Immutable Credit Ledger</h3>
            <div className="table-wrap">
              <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 12 }}>
                <thead>
                  <tr style={{ textAlign: "left", color: "var(--text-secondary)", borderBottom: "1px solid var(--border-hairline)" }}>
                    <th style={{ padding: "8px 4px" }}>Kind</th>
                    <th style={{ padding: "8px 4px" }}>Amount</th>
                    <th style={{ padding: "8px 4px" }}>Balance After</th>
                    <th style={{ padding: "8px 4px" }}>Description</th>
                    <th style={{ padding: "8px 4px" }}>Created</th>
                  </tr>
                </thead>
                <tbody className="mono">
                  {(bootstrap?.credits?.ledger ?? []).map((row) => (
                    <tr key={row.entry_id} style={{ borderBottom: "1px solid var(--border-hairline)" }}>
                      <td style={{ padding: "8px 4px" }}>{row.kind}</td>
                      <td style={{ padding: "8px 4px", color: row.amount_nano_usd >= 0 ? "var(--status-ok)" : "var(--accent-sunrise)", fontWeight: 600 }}>
                        {formatUsd(row.amount_nano_usd)}
                      </td>
                      <td style={{ padding: "8px 4px" }}>{formatUsd(row.balance_after_nano_usd)}</td>
                      <td style={{ padding: "8px 4px", fontFamily: "var(--font-sans)" }}>{row.description}</td>
                      <td style={{ padding: "8px 4px", color: "var(--text-secondary)" }}>{row.created_at}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </section>
        </div>
      ) : null}

      {tab === "keys" ? (
        <section className="card">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 12, flexWrap: "wrap", gap: 8 }}>
            <h2 style={{ margin: 0, fontSize: 15 }}>Tenant API Keys (`orb_...`)</h2>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <button type="button" className="btn" onClick={() => setShowConnectStudio((v) => !v)}>
                <Terminal size={13} /> AI / MCP Setup Studio
              </button>
              <button className="btn btn-primary" onClick={createApiKey} disabled={busy}>
                + Generate API Key
              </button>
            </div>
          </div>
          {showConnectStudio ? (
            <div style={{ marginBottom: 14 }}>
              <ConnectOrbitPanel
                apiBaseUrl={bootstrap?.orbit_api_base_url ?? ""}
                portalOrigin={window.location.origin}
                siteBaseUrl={SITE_BASE}
                freshApiKey={freshApiKey}
                onDismissKey={() => setFreshApiKey(null)}
                onClose={() => setShowConnectStudio(false)}
              />
            </div>
          ) : null}
          {freshApiKey ? (
            <div className="mono" style={{ background: "var(--bg-alpine-night)", color: "var(--ink-ivory)", border: "1px solid #1E2430", borderRadius: 8, padding: 12, marginBottom: 12, fontSize: 12, overflowWrap: "anywhere" }}>
              Copy now (shown once): {freshApiKey}
            </div>
          ) : null}
          <div className="table-wrap">
            <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 12 }}>
              <thead>
                <tr style={{ textAlign: "left", color: "var(--text-secondary)", borderBottom: "1px solid var(--border-hairline)" }}>
                  <th style={{ padding: "8px 4px" }}>Name</th>
                  <th style={{ padding: "8px 4px" }}>Prefix</th>
                  <th style={{ padding: "8px 4px" }}>Roles</th>
                  <th style={{ padding: "8px 4px" }}>Status</th>
                  <th style={{ padding: "8px 4px" }}>Action</th>
                </tr>
              </thead>
              <tbody className="mono">
                {apiKeys.map((k) => (
                  <tr key={k.key_id} style={{ borderBottom: "1px solid var(--border-hairline)" }}>
                    <td style={{ padding: "8px 4px" }}>{k.name}</td>
                    <td style={{ padding: "8px 4px" }}>{k.key_prefix}...</td>
                    <td style={{ padding: "8px 4px" }}>{k.roles.join(", ")}</td>
                    <td style={{ padding: "8px 4px" }}>{k.revoked_at ? "revoked" : "active"}</td>
                    <td style={{ padding: "8px 4px" }}>
                      {!k.revoked_at ? (
                        <button className="btn btn-sm" onClick={() => revokeApiKey(k.key_id)} disabled={busy}>Revoke</button>
                      ) : null}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      ) : null}
        </main>

        <nav className="cloud-mobile-bottom-nav" aria-label="Mobile portal navigation">
          <button type="button" className={`cloud-mobile-nav-item ${tab === "onboarding" ? "is-active" : ""}`} onClick={() => setTab("onboarding")}>
            <Terminal size={16} strokeWidth={1.5} />
            <span>Setup</span>
          </button>
          <button type="button" className={`cloud-mobile-nav-item ${tab === "wallet" ? "is-active" : ""}`} onClick={() => setTab("wallet")}>
            <CreditCard size={16} strokeWidth={1.5} />
            <span>Credits</span>
          </button>
          <button type="button" className={`cloud-mobile-nav-item ${tab === "keys" ? "is-active" : ""}`} onClick={() => setTab("keys")}>
            <KeyRound size={16} strokeWidth={1.5} />
            <span>Keys</span>
          </button>
          <button type="button" className="cloud-mobile-nav-item" onClick={handleSignOut}>
            <Lock size={16} strokeWidth={1.5} />
            <span>Sign out</span>
          </button>
        </nav>
      </div>

      {selectedInvoice ? (
        <div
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
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", borderBottom: "1px solid #e5e7eb", paddingBottom: 12 }}>
              <div>
                <div style={{ fontSize: 11, textTransform: "uppercase", letterSpacing: 1, color: "#6b7280" }}>
                  {selectedInvoice.document_kind === "tax_invoice"
                    ? "TAX INVOICE (CGST RULE 46)"
                    : selectedInvoice.document_kind === "export_receipt"
                      ? "EXPORT PAYMENT RECEIPT (DODO MOR)"
                      : "BILL OF SUPPLY"}
                </div>
                <h2 style={{ margin: "4px 0 0", fontSize: 20 }}>
                  {selectedInvoice.invoice_number}
                </h2>
              </div>
              <div style={{ textAlign: "right", fontSize: 12 }}>
                <div><strong>Issued:</strong> {selectedInvoice.issued_at.slice(0, 10)}</div>
                <div><strong>FY:</strong> {selectedInvoice.fy_code}</div>
                <div><strong>Payment Ref:</strong> {selectedInvoice.external_payment_id}</div>
              </div>
            </div>

            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 16, fontSize: 12 }}>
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

            <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 12, borderTop: "1px solid #e5e7eb", borderBottom: "1px solid #e5e7eb" }}>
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

            <div style={{ display: "flex", justifyContent: "space-between", fontSize: 11, color: "#4b5563" }}>
              <span>Reverse Charge: {selectedInvoice.reverse_charge ? "Yes" : "No"}</span>
              <span>Credited Wallet Amount: {formatUsd(selectedInvoice.credited_nano_usd)}</span>
            </div>

            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" className="btn" style={{ color: "#111827", borderColor: "#d1d5db" }} onClick={() => setSelectedInvoice(null)}>
                Close
              </button>
              <button type="button" className="btn btn-primary" onClick={() => window.print()}>
                Print / Save PDF
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
