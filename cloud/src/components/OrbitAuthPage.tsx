import React, { useState } from "react";
import { AtSign, ChevronLeft, Lock } from "lucide-react";
import {
  EmailVerificationRequiredError,
  resendVerificationOtp,
  signInWithEmail,
  signUpWithEmail,
  startSocialSignIn,
  verifyEmailOtp,
} from "../lib/neonAuth";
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
      // Always non-enumerating regardless of upstream account existence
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
      setErrorMsg(err instanceof Error ? err.message : `${provider} sign-in failed`);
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
      setErrorMsg(err instanceof Error ? err.message : "Authentication failed");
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
      setErrorMsg(err instanceof Error ? err.message : "Could not resend verification code.");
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

  return (
    <div className="oap-shell">
      <aside className="oap-left" aria-label="ORBIT Cloud overview">
        <div className="oap-left-aurora" aria-hidden="true" />
        <svg className="oap-wave-svg" viewBox="0 0 800 500" fill="none" aria-hidden="true">
          {Array.from({ length: 18 }, (_, i) => {
            const y = 80 + i * 18;
            return (
              <path
                key={i}
                d={`M -40 ${y} C 220 ${y - 90 + i * 4}, 480 ${y + 110 - i * 3}, 840 ${y - 20}`}
                stroke={i % 4 === 0 ? "rgba(229, 152, 75, 0.34)" : "rgba(244, 234, 213, 0.14)"}
                strokeWidth="1"
              />
            );
          })}
        </svg>

        <a href={`${siteBaseUrl}/`} className="oap-brand">
          <span className="oap-brand-mark" aria-hidden="true">
            <Lock size={15} />
          </span>
          <span>ORBIT</span>
        </a>

        <div className="oap-quote-wrap">
          <p className="oap-quote">
            &ldquo;ORBIT gives our agent fleet deterministic crash recovery, hard $0.00 spend caps, and zero-leak BYOK routing in production.&rdquo;
          </p>
          <span className="oap-quote-author">~ Systems Engineering, ORBIT</span>
        </div>
      </aside>

      <main className="oap-right">
        <div className="oap-top-bar">
          {onBack ? (
            <button type="button" onClick={onBack} className="oap-back-link" style={{ background: "none", border: 0, cursor: "pointer", padding: 0 }}>
              <ChevronLeft size={16} aria-hidden="true" />
              <span>Back</span>
            </button>
          ) : (
            <a href={`${siteBaseUrl}/`} className="oap-back-link">
              <ChevronLeft size={16} aria-hidden="true" />
              <span>Home</span>
            </a>
          )}
        </div>

        <div className="oap-center">
          <div className="oap-box">
            <div>
              <h1 className="oap-title">Sign In or Join Now!</h1>
              <p className="oap-sub">Sign in or create your ORBIT Cloud account.</p>
            </div>

            {errorMsg && (
              <div className="oap-error" role="alert">
                {errorMsg}
              </div>
            )}

            <button
              type="button"
              className="oap-oauth-btn"
              disabled={busy}
              onClick={() => handleSocial("google")}
            >
              <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true">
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
              <span>Continue with Google</span>
            </button>

            <button
              type="button"
              className="oap-oauth-btn"
              disabled={busy}
              onClick={() => handleSocial("github")}
            >
              <svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                <path d="M12 0C5.37 0 0 5.37 0 12c0 5.31 3.435 9.795 8.205 11.385.6.105.825-.255.825-.57 0-.285-.015-1.23-.015-2.235-3.015.555-3.795-.735-4.035-1.41-.135-.345-.72-1.41-1.23-1.695-.42-.225-1.02-.78-.015-.795.945-.015 1.62.87 1.845 1.23 1.08 1.815 2.805 1.305 3.495.99.105-.78.42-1.305.765-1.605-2.67-.3-5.46-1.335-5.46-5.925 0-1.305.465-2.385 1.23-3.225-.12-.3-.54-1.53.12-3.18 0 0 1.005-.315 3.3 1.23.96-.27 1.98-.405 3-.405s2.04.135 3 .405c2.295-1.56 3.3-1.23 3.3-1.23.66 1.65.24 2.88.12 3.18.765.84 1.23 1.905 1.23 3.225 0 4.605-2.805 5.625-5.475 5.925.435.375.81 1.095.81 2.22 0 1.605-.015 2.895-.015 3.3 0 .315.225.69.825.57A12.02 12.02 0 0 0 24 12c0-6.63-5.37-12-12-12Z" />
              </svg>
              <span>Continue with GitHub</span>
            </button>

            <div className="oap-divider">OR</div>

            <form onSubmit={handleEmailStep} style={{ display: "grid", gap: "0.75rem" }}>
              <div>
                <label className="oap-field-label" htmlFor="oap-email">
                  Enter your email address to sign in or create an account
                </label>
                <div className="oap-input-wrap">
                  <span className="oap-input-icon" aria-hidden="true">
                    <AtSign size={15} />
                  </span>
                  <input
                    id="oap-email"
                    className="oap-input"
                    type="email"
                    required
                    placeholder="your.email@example.com"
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
                        Full Name
                      </label>
                      <input
                        id="oap-name"
                        className="oap-input oap-input--plain"
                        type="text"
                        placeholder="Jane Doe"
                        value={fullName}
                        onChange={(e) => setFullName(e.target.value)}
                      />
                    </div>
                  )}

                  <div>
                    <label className="oap-field-label" htmlFor="oap-password">
                      Password
                    </label>
                    <input
                      id="oap-password"
                      className="oap-input oap-input--plain"
                      type="password"
                      autoComplete={authMode === "signin" ? "current-password" : "new-password"}
                      required
                      minLength={8}
                      placeholder="At least 8 characters"
                      value={password}
                      onChange={(e) => setPassword(e.target.value)}
                    />
                  </div>

                  <div className="oap-mode-row">
                    <span>
                      {authMode === "signin" ? "New to ORBIT?" : "Already have an account?"}
                    </span>
                    <div style={{ display: "flex", gap: "0.75rem", alignItems: "center" }}>
                      {authMode === "signin" ? (
                        <button
                          type="button"
                          className="oap-text-btn"
                          onClick={() => void handleForgotPassword()}
                          disabled={busy}
                        >
                          Forgot password?
                        </button>
                      ) : null}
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
                      <button
                        type="button"
                        className="oap-text-btn"
                        onClick={() =>
                          setAuthMode(authMode === "signin" ? "signup" : "signin")
                        }
                      >
                        {authMode === "signin" ? "Create Account" : "Sign In instead"}
                      </button>
                    </div>
                  </div>
                  {resetMsg ? (
                    <div
                      role="status"
                      style={{
                        fontSize: "0.82rem",
                        color: "#4ADE80",
                        background: "rgba(74, 222, 128, 0.08)",
                        border: "1px solid rgba(74, 222, 128, 0.28)",
                        borderRadius: 8,
                        padding: "0.55rem 0.75rem",
                      }}
                    >
                      {resetMsg}
                    </div>
                  ) : null}
                </>
              )}

              {step === "verify_otp" && (
                <>
                  <div>
                    <label className="oap-field-label" htmlFor="oap-otp">
                      Email Verification Code
                    </label>
                    <input
                      id="oap-otp"
                      className="oap-input oap-input--plain"
                      type="text"
                      inputMode="numeric"
                      autoComplete="one-time-code"
                      autoFocus
                      required
                      placeholder="Enter 6-digit code"
                      value={otpCode}
                      onChange={(e) => setOtpCode(e.target.value)}
                      style={{ letterSpacing: "0.22em", fontSize: "1.05rem" }}
                    />
                  </div>

                  <div className="oap-mode-row">
                    <span>Already verified?</span>
                    <div style={{ display: "flex", gap: "0.75rem", alignItems: "center" }}>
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
                        Back to Sign In
                      </button>
                    </div>
                  </div>
                  {resetMsg ? (
                    <div
                      role="status"
                      style={{
                        fontSize: "0.82rem",
                        color: "#4ADE80",
                        background: "rgba(74, 222, 128, 0.08)",
                        border: "1px solid rgba(74, 222, 128, 0.28)",
                        borderRadius: 8,
                        padding: "0.55rem 0.75rem",
                      }}
                    >
                      {resetMsg}
                    </div>
                  ) : null}
                </>
              )}

              <button type="submit" className="oap-oauth-btn" disabled={busy}>
                {busy
                  ? "Connecting..."
                  : step === "email"
                    ? "Continue With Email"
                    : step === "verify_otp"
                      ? "Verify Code & Continue"
                      : authMode === "signin"
                        ? "Sign In With Email"
                        : "Create Account With Email"}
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
                By clicking continue, you agree to our{" "}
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
                className="oap-text-btn"
                style={{ color: "#6b7280", fontWeight: 500 }}
                onClick={() => setShowDevBypass((v) => !v)}
              >
                {showDevBypass ? "Hide local dev bypass" : "Local dev bypass"}
              </button>
            </div>

            {showDevBypass && (
              <form onSubmit={handleDevSubmit} style={{ display: "grid", gap: "0.5rem" }}>
                <input
                  className="oap-input oap-input--plain"
                  type="email"
                  placeholder="founder@startup.dev"
                  value={devEmail}
                  onChange={(e) => setDevEmail(e.target.value)}
                />
                <button type="submit" className="oap-oauth-btn">
                  Enter Local Dev Portal
                </button>
              </form>
            )}
          </div>
        </div>
      </main>
    </div>
  );
}
