import React, { useState } from "react";
import { AtSign, CheckCircle2, ChevronLeft, Eye, EyeOff, Lock, ShieldCheck } from "lucide-react";
import {
  EmailVerificationRequiredError,
  resendVerificationOtp,
  signInWithEmail,
  signUpWithEmail,
  startSocialSignIn,
  verifyEmailOtp,
} from "../lib/neonAuth";
import { OrbitB2BFooter } from "./OrbitB2BFooter";
import "./OrbitAuthPage.css";

interface OrbitAuthPageProps {
  neonAuthUrl?: string;
  siteBaseUrl: string;
  signupConsent: boolean;
  initialDiagnostic?: string | null;
  onConsentChange: (checked: boolean) => void;
  onAuthenticated: (token: string, email?: string) => void;
  onDevSignIn: (email: string) => void;
  onBack?: () => void;
}

const KERNEL_GUARANTEES = [
  {
    idx: "01",
    title: "Durable fencing",
    detail: "Monotonic attempt_epoch blocks stale worker writes after crashes.",
  },
  {
    idx: "02",
    title: "Zero-overshoot budgets",
    detail: "Atomic NanoUsd reservations enforce hard $0.00 spend ceilings.",
  },
  {
    idx: "03",
    title: "Zero-leak BYOK vault",
    detail: "Provider keys encrypted with AES-256-GCM, never exposed in prompts.",
  },
];

function formatAuthError(err: unknown, fallback: string): string {
  const raw = err instanceof Error ? err.message : fallback;
  if (/os error 10013|Network connection failed|Failed to fetch|NEON_AUTH_UPSTREAM_FAILED|\(502\)/i.test(raw)) {
    return "Unable to reach the authentication service right now. Check your network connection, VPN, or firewall and try again.";
  }
  return raw;
}

export function OrbitAuthPage({
  neonAuthUrl,
  siteBaseUrl,
  signupConsent,
  initialDiagnostic,
  onConsentChange,
  onAuthenticated,
  onDevSignIn,
  onBack,
}: OrbitAuthPageProps) {
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [fullName, setFullName] = useState("");
  const [otpCode, setOtpCode] = useState("");
  const [step, setStep] = useState<"email" | "password" | "verify_otp">("email");
  const [authMode, setAuthMode] = useState<"signin" | "signup">("signin");
  const [showDevBypass, setShowDevBypass] = useState(false);
  const [showPassword, setShowPassword] = useState(false);
  const [devEmail, setDevEmail] = useState("");
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(initialDiagnostic ?? null);
  const [resetMsg, setResetMsg] = useState<string | null>(null);

  const handleForgotPassword = async () => {
    const trimmed = email.trim();
    if (!trimmed || !trimmed.includes("@")) {
      setErrorMsg("Enter your email address above first.");
      return;
    }
    setBusy(true);
    setErrorMsg(null);
    setResetMsg(null);
    try {
      const base =
        typeof window !== "undefined" ? `${window.location.origin}/api/neon-auth` : "/api/neon-auth";
      await fetch(`${base}/forget-password`, {
        method: "POST",
        credentials: "include",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          email: trimmed,
          redirectTo: typeof window !== "undefined" ? `${window.location.origin}/app/login` : "/app/login",
        }),
      }).catch(() => undefined);
      setResetMsg("If an account exists for that email, a single-use reset link has been sent.");
    } finally {
      setBusy(false);
    }
  };

  const ensureConsent = () => {
    if (!signupConsent) {
      setErrorMsg("Please agree to the Terms of Service & Privacy Policy below to continue.");
      return false;
    }
    return true;
  };

  const handleSocial = async (provider: "google" | "github") => {
    if (!ensureConsent()) return;
    if (!neonAuthUrl) {
      setErrorMsg("VITE_NEON_AUTH_URL is not configured.");
      return;
    }
    setBusy(true);
    setErrorMsg(null);
    try {
      await startSocialSignIn(neonAuthUrl, provider);
    } catch (err) {
      setErrorMsg(formatAuthError(err, `${provider} sign-in failed`));
      setBusy(false);
    }
  };

  const handleEmailStep = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!ensureConsent()) return;
    const trimmed = email.trim();
    if (!trimmed || !trimmed.includes("@")) {
      setErrorMsg("Enter a valid email address.");
      return;
    }
    if (step === "email") {
      setErrorMsg(null);
      setStep("password");
      return;
    }
    if (!neonAuthUrl) {
      setErrorMsg("VITE_NEON_AUTH_URL is not configured.");
      return;
    }
    if (step === "password" && password.length < 8) {
      setErrorMsg("Password must be at least 8 characters.");
      return;
    }

    setBusy(true);
    setErrorMsg(null);
    setResetMsg(null);
    try {
      if (step === "verify_otp") {
        const cleanOtp = otpCode.trim();
        if (!cleanOtp) {
          setErrorMsg("Enter the verification code sent to your email.");
          return;
        }
        const verified = await verifyEmailOtp(neonAuthUrl, trimmed, cleanOtp, password || undefined);
        onAuthenticated(verified.token, verified.email ?? trimmed);
        return;
      }
      const result =
        authMode === "signin"
          ? await signInWithEmail(neonAuthUrl, trimmed, password)
          : await signUpWithEmail(neonAuthUrl, fullName, trimmed, password);
      onAuthenticated(result.token, result.email ?? trimmed);
    } catch (err) {
      if (err instanceof EmailVerificationRequiredError) {
        setStep("verify_otp");
        setErrorMsg(null);
        setResetMsg(
          `We sent a verification code to ${err.email}. Enter it below to verify your account.`,
        );
        return;
      }
      setErrorMsg(formatAuthError(err, "Authentication failed"));
    } finally {
      setBusy(false);
    }
  };

  const handleResendOtp = async () => {
    const trimmed = email.trim();
    if (!trimmed || !neonAuthUrl) return;
    setBusy(true);
    setErrorMsg(null);
    try {
      await resendVerificationOtp(neonAuthUrl, trimmed);
      setResetMsg(`A fresh verification code was sent to ${trimmed}.`);
    } catch (err) {
      setErrorMsg(formatAuthError(err, "Could not resend verification code."));
    } finally {
      setBusy(false);
    }
  };

  const handleDevSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!ensureConsent()) return;
    const trimmed = devEmail.trim();
    if (!trimmed || !trimmed.includes("@")) {
      setErrorMsg("Enter a valid local dev email.");
      return;
    }
    onDevSignIn(trimmed);
  };

  const switchMode = (nextMode: "signin" | "signup") => {
    setAuthMode(nextMode);
    setErrorMsg(null);
    setResetMsg(null);
    if (step === "verify_otp") setStep("password");
  };

  const heading =
    step === "verify_otp"
      ? "Verify your email"
      : authMode === "signup"
        ? "Create your workspace"
        : "Sign in to ORBIT";

  const subheading =
    step === "verify_otp"
      ? "Enter the 6-digit code sent to your inbox to finish signing in."
      : authMode === "signup"
        ? "Deploy governed AI agents with hard spend caps and crash recovery."
        : "Access your projects, BYOK vault, and live execution console.";

  return (
    <div className="oap-page">
      <div className="oap-shell">
        <aside className="oap-left" aria-label="ORBIT execution kernel overview">
          <div className="oap-grid-bg" aria-hidden="true" />
          <div className="oap-glow" aria-hidden="true" />

          <div className="oap-left-top">
            <a href={`${siteBaseUrl}/`} className="oap-brand" aria-label="ORBIT Home">
              <svg width="24" height="24" viewBox="0 0 24 24" fill="none" aria-hidden="true">
                <circle cx="12" cy="12" r="9.5" stroke="var(--ink-primary)" strokeWidth="1.5" />
                <circle cx="12" cy="12" r="5.2" stroke="var(--accent-brand)" strokeWidth="1.5" />
                <circle cx="12" cy="12" r="1.9" fill="var(--ink-primary)" />
              </svg>
              <span>ORBIT</span>
            </a>
            <span className="oap-kernel-badge mono">
              <span className="oap-status-dot" aria-hidden="true" />
              INV-01 — INV-06 enforced
            </span>
          </div>

          <div className="oap-visual-wrap" aria-hidden="true">
            <div className="oap-orbit-system">
              <div className="oap-ring oap-ring-outer">
                <span className="oap-node oap-node-a" />
                <span className="oap-node oap-node-b" />
              </div>
              <div className="oap-ring oap-ring-mid">
                <span className="oap-node oap-node-c" />
              </div>
              <div className="oap-ring oap-ring-inner">
                <span className="oap-node oap-node-d" />
              </div>
              <div className="oap-core">
                <Lock size={16} strokeWidth={1.7} />
              </div>
            </div>
          </div>

          <div className="oap-left-copy">
            <h2 className="oap-editorial-headline">
              Deterministic control for autonomous AI agents.
            </h2>
            <p className="oap-editorial-sub">
              One zero-trust gateway for multi-provider routing, crash recovery, and verifiable spend limits.
            </p>

            <div className="oap-ledger">
              {KERNEL_GUARANTEES.map((g) => (
                <div key={g.idx} className="oap-ledger-row">
                  <span className="oap-ledger-idx mono">{g.idx}</span>
                  <div>
                    <div className="oap-ledger-title">{g.title}</div>
                    <div className="oap-ledger-detail">{g.detail}</div>
                  </div>
                </div>
              ))}
            </div>
          </div>

          <div className="oap-left-foot mono">
            <span>orbitd userspace kernel</span>
            <span>AES-256-GCM · RLS · NanoUsd</span>
          </div>
        </aside>

        <main className="oap-right">
          <div className="oap-top-bar">
            {onBack ? (
              <button type="button" onClick={onBack} className="oap-back-link">
                <ChevronLeft size={16} aria-hidden="true" />
                <span>Back</span>
              </button>
            ) : (
              <a href={`${siteBaseUrl}/`} className="oap-back-link">
                <ChevronLeft size={16} aria-hidden="true" />
                <span>Home</span>
              </a>
            )}
            <span className="oap-trust-chip">
              <ShieldCheck size={13} aria-hidden="true" />
              <span>Zero-trust auth</span>
            </span>
          </div>

          <div className="oap-center">
            <div className="oap-card">
              <div className="oap-card-head">
                <h1 className="oap-title">{heading}</h1>
                <p className="oap-sub">{subheading}</p>
              </div>

              {step !== "verify_otp" && (
                <div className="oap-mode-tabs" role="tablist" aria-label="Authentication mode">
                  <button
                    type="button"
                    role="tab"
                    aria-selected={authMode === "signin"}
                    className={`oap-mode-tab ${authMode === "signin" ? "is-active" : ""}`}
                    onClick={() => switchMode("signin")}
                  >
                    Sign in
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={authMode === "signup"}
                    className={`oap-mode-tab ${authMode === "signup" ? "is-active" : ""}`}
                    onClick={() => switchMode("signup")}
                  >
                    Create account
                  </button>
                </div>
              )}

              {errorMsg && (
                <div className="oap-error" role="alert">
                  {errorMsg}
                </div>
              )}

              {resetMsg && (
                <div className="oap-notice" role="status">
                  <CheckCircle2 size={14} style={{ flexShrink: 0 }} aria-hidden="true" />
                  <span>{resetMsg}</span>
                </div>
              )}

              {step !== "verify_otp" && (
                <>
                  <div className="oap-oauth-row">
                    <button
                      type="button"
                      className="oap-oauth-btn"
                      disabled={busy}
                      onClick={() => handleSocial("google")}
                    >
                      <svg width="17" height="17" viewBox="0 0 24 24" aria-hidden="true">
                        <path
                          fill="#4285F4"
                          d="M23.745 12.27c0-.7-.06-1.4-.19-2.07H12v4.51h6.6c-.29 1.52-1.14 2.82-2.4 3.68v3.05h3.88c2.27-2.09 3.665-5.17 3.665-9.17Z"
                        />
                        <path
                          fill="#34A853"
                          d="M12 24c3.24 0 5.95-1.08 7.93-2.91l-3.88-3.05c-1.08.72-2.45 1.16-4.05 1.16-3.12 0-5.77-2.11-6.72-4.96H1.29v3.14C3.26 21.3 7.31 24 12 24Z"
                        />
                        <path
                          fill="#FBBC05"
                          d="M5.28 14.24c-.24-.72-.38-1.49-.38-2.24s.14-1.52.38-2.24V6.62H1.29C.47 8.24 0 10.06 0 12s.47 3.76 1.29 5.38l3.99-3.14Z"
                        />
                        <path
                          fill="#EA4335"
                          d="M12 4.75c1.77 0 3.35.61 4.6 1.8l3.42-3.42C17.95 1.19 15.24 0 12 0 7.31 0 3.26 2.7 1.29 6.62l3.99 3.14c.95-2.85 3.6-4.96 6.72-4.96Z"
                        />
                      </svg>
                      <span>Google</span>
                    </button>

                    <button
                      type="button"
                      className="oap-oauth-btn"
                      disabled={busy}
                      onClick={() => handleSocial("github")}
                    >
                      <svg width="17" height="17" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                        <path d="M12 0C5.37 0 0 5.37 0 12c0 5.31 3.435 9.795 8.205 11.385.6.105.825-.255.825-.57 0-.285-.015-1.23-.015-2.235-3.015.555-3.795-.735-4.035-1.41-.135-.345-.72-1.41-1.23-1.695-.42-.225-1.02-.78-.015-.795.945-.015 1.62.87 1.845 1.23 1.08 1.815 2.805 1.305 3.495.99.105-.78.42-1.305.765-1.605-2.67-.3-5.46-1.335-5.46-5.925 0-1.305.465-2.385 1.23-3.225-.12-.3-.54-1.53.12-3.18 0 0 1.005-.315 3.3 1.23.96-.27 1.98-.405 3-.405s2.04.135 3 .405c2.295-1.56 3.3-1.23 3.3-1.23.66 1.65.24 2.88.12 3.18.765.84 1.23 1.905 1.23 3.225 0 4.605-2.805 5.625-5.475 5.925.435.375.81 1.095.81 2.22 0 1.605-.015 2.895-.015 3.3 0 .315.225.69.825.57A12.02 12.02 0 0 0 24 12c0-6.63-5.37-12-12-12Z" />
                      </svg>
                      <span>GitHub</span>
                    </button>
                  </div>

                  <div className="oap-divider">or continue with email</div>
                </>
              )}

              <form onSubmit={handleEmailStep} className="oap-form">
                <div>
                  <label className="oap-field-label" htmlFor="oap-email">
                    Work email
                  </label>
                  <div className="oap-input-wrap">
                    <span className="oap-input-icon" aria-hidden="true">
                      <AtSign size={15} />
                    </span>
                    <input
                      id="oap-email"
                      className="oap-input"
                      type="email"
                      autoComplete="email"
                      required
                      placeholder="you@company.com"
                      value={email}
                      onChange={(e) => setEmail(e.target.value)}
                    />
                  </div>
                </div>

                {step === "password" && (
                  <>
                    {authMode === "signup" && (
                      <div>
                        <label className="oap-field-label" htmlFor="oap-name">
                          Full name
                        </label>
                        <input
                          id="oap-name"
                          className="oap-input oap-input--plain"
                          type="text"
                          autoComplete="name"
                          placeholder="Jane Doe"
                          value={fullName}
                          onChange={(e) => setFullName(e.target.value)}
                        />
                      </div>
                    )}

                    <div>
                      <div className="oap-label-row">
                        <label className="oap-field-label" htmlFor="oap-password" style={{ marginBottom: 0 }}>
                          Password
                        </label>
                        {authMode === "signin" && (
                          <button
                            type="button"
                            className="oap-text-btn"
                            onClick={() => void handleForgotPassword()}
                            disabled={busy}
                          >
                            Forgot password?
                          </button>
                        )}
                      </div>
                      <div className="oap-input-wrap">
                        <input
                          id="oap-password"
                          className="oap-input oap-input--plain oap-input--pw"
                          type={showPassword ? "text" : "password"}
                          autoComplete={authMode === "signin" ? "current-password" : "new-password"}
                          required
                          minLength={8}
                          placeholder="At least 8 characters"
                          value={password}
                          onChange={(e) => setPassword(e.target.value)}
                        />
                        <button
                          type="button"
                          className="oap-pw-toggle"
                          aria-label={showPassword ? "Hide password" : "Show password"}
                          onClick={() => setShowPassword((v) => !v)}
                        >
                          {showPassword ? <EyeOff size={15} /> : <Eye size={15} />}
                        </button>
                      </div>
                    </div>

                    <div className="oap-mode-row">
                      <span>Have a verification code?</span>
                      <button
                        type="button"
                        className="oap-text-btn"
                        onClick={() => {
                          setStep("verify_otp");
                          setErrorMsg(null);
                          setResetMsg("Enter the verification code sent to your email.");
                        }}
                      >
                        Enter code
                      </button>
                    </div>
                  </>
                )}

                {step === "verify_otp" && (
                  <>
                    <div>
                      <label className="oap-field-label" htmlFor="oap-otp">
                        Verification code
                      </label>
                      <input
                        id="oap-otp"
                        className="oap-input oap-input--plain oap-input--otp mono"
                        type="text"
                        inputMode="numeric"
                        autoComplete="one-time-code"
                        autoFocus
                        required
                        placeholder="000000"
                        value={otpCode}
                        onChange={(e) => setOtpCode(e.target.value)}
                      />
                    </div>

                    <div className="oap-mode-row">
                      <button
                        type="button"
                        className="oap-text-btn"
                        onClick={() => void handleResendOtp()}
                        disabled={busy}
                      >
                        Resend code
                      </button>
                      <button
                        type="button"
                        className="oap-text-btn"
                        onClick={() => {
                          setStep("password");
                          setAuthMode("signin");
                          setErrorMsg(null);
                        }}
                      >
                        Back to sign in
                      </button>
                    </div>
                  </>
                )}

                <button type="submit" className="oap-primary-btn" disabled={busy}>
                  {busy
                    ? "Connecting…"
                    : step === "email"
                      ? "Continue with email"
                      : step === "verify_otp"
                        ? "Verify code & continue"
                        : authMode === "signin"
                          ? "Sign in"
                          : "Create account"}
                </button>
              </form>

              <label className="oap-consent">
                <input
                  type="checkbox"
                  checked={signupConsent}
                  onChange={(e) => {
                    onConsentChange(e.target.checked);
                    if (e.target.checked) setErrorMsg(null);
                  }}
                />
                <span>
                  I agree to the{" "}
                  <a href={`${siteBaseUrl}/terms/`} target="_blank" rel="noopener noreferrer">
                    Terms of Service
                  </a>{" "}
                  and{" "}
                  <a href={`${siteBaseUrl}/privacy/`} target="_blank" rel="noopener noreferrer">
                    Privacy Policy
                  </a>
                  .
                </span>
              </label>

              <div className="oap-dev-toggle">
                <button
                  type="button"
                  className="oap-text-btn oap-text-btn--muted"
                  onClick={() => setShowDevBypass((v) => !v)}
                >
                  {showDevBypass ? "Hide local dev bypass" : "Local dev bypass"}
                </button>
              </div>

              {showDevBypass && (
                <form onSubmit={handleDevSubmit} className="oap-form" style={{ gap: "0.5rem" }}>
                  <input
                    className="oap-input oap-input--plain"
                    type="email"
                    placeholder="founder@startup.dev"
                    value={devEmail}
                    onChange={(e) => setDevEmail(e.target.value)}
                  />
                  <button type="submit" className="oap-oauth-btn">
                    Enter local dev portal
                  </button>
                </form>
              )}
            </div>
          </div>
        </main>
      </div>
      <OrbitB2BFooter siteBaseUrl={siteBaseUrl} />
    </div>
  );
}
