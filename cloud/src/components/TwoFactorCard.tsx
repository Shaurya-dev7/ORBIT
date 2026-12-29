import React, { useState } from "react";
import { Check, Copy, Download, KeyRound, ShieldCheck } from "lucide-react";
import { useToast } from "./ToastProvider";

export interface TwoFactorCardProps {
  twoFactorEnabled?: boolean;
  onRefreshSession?: () => Promise<void> | void;
}

export function TwoFactorCard({
  twoFactorEnabled = false,
  onRefreshSession,
}: TwoFactorCardProps) {
  const { pushToast } = useToast();
  const [enabled, setEnabled] = useState(twoFactorEnabled);
  const [step, setStep] = useState<"idle" | "enrolling" | "disabling" | "unsupported">("idle");
  const [password, setPassword] = useState("");
  const [totpUri, setTotpUri] = useState<string | null>(null);
  const [totpCode, setTotpCode] = useState("");
  const [backupCodes, setBackupCodes] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [fieldError, setFieldError] = useState<string | null>(null);
  const [copiedUri, setCopiedUri] = useState(false);

  const authBase =
    typeof window !== "undefined" ? `${window.location.origin}/api/neon-auth` : "/api/neon-auth";

  const startEnrollment = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!password.trim()) {
      setFieldError("Enter your account password to start 2FA enrollment.");
      return;
    }
    setBusy(true);
    setFieldError(null);
    try {
      const res = await fetch(`${authBase}/two-factor/enable`, {
        method: "POST",
        credentials: "include",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ password: password.trim() }),
      });
      if (res.status === 404 || res.status === 501) {
        setStep("unsupported");
        return;
      }
      const data = (await res.json().catch(() => ({}))) as {
        totpURI?: string;
        totpUri?: string;
        backupCodes?: string[];
        message?: string;
        error?: string;
      };
      if (!res.ok) {
        const msg = data.message || data.error || `2FA setup failed (${res.status})`;
        if (/not enabled|not found|unsupported/i.test(msg)) {
          setStep("unsupported");
          return;
        }
        setFieldError(msg);
        return;
      }
      setTotpUri(data.totpURI ?? data.totpUri ?? null);
      setBackupCodes(Array.isArray(data.backupCodes) ? data.backupCodes : []);
      setStep("enrolling");
      setPassword("");
    } catch (err) {
      setFieldError(err instanceof Error ? err.message : "Failed to start 2FA setup");
    } finally {
      setBusy(false);
    }
  };

  const verifyEnrollment = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleaned = totpCode.replace(/\s+/g, "");
    if (!/^\d{6}$/.test(cleaned)) {
      setFieldError("Enter the 6-digit code from your authenticator app.");
      return;
    }
    setBusy(true);
    setFieldError(null);
    try {
      const res = await fetch(`${authBase}/two-factor/verify-totp`, {
        method: "POST",
        credentials: "include",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ code: cleaned }),
      });
      if (!res.ok) {
        const data = (await res.json().catch(() => ({}))) as { message?: string };
        setFieldError(data.message || `Invalid verification code (${res.status})`);
        return;
      }
      setEnabled(true);
      setStep("idle");
      setTotpCode("");
      pushToast({ title: "Two-Factor Authentication enabled", variant: "success" });
      await onRefreshSession?.();
    } catch (err) {
      setFieldError(err instanceof Error ? err.message : "Verification failed");
    } finally {
      setBusy(false);
    }
  };

  const disableTwoFactor = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!password.trim()) {
      setFieldError("Enter your password to disable 2FA.");
      return;
    }
    setBusy(true);
    setFieldError(null);
    try {
      const res = await fetch(`${authBase}/two-factor/disable`, {
        method: "POST",
        credentials: "include",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ password: password.trim() }),
      });
      if (!res.ok) {
        const data = (await res.json().catch(() => ({}))) as { message?: string };
        setFieldError(data.message || `Could not disable 2FA (${res.status})`);
        return;
      }
      setEnabled(false);
      setStep("idle");
      setPassword("");
      setBackupCodes([]);
      pushToast({ title: "Two-Factor Authentication disabled", variant: "warning" });
      await onRefreshSession?.();
    } catch (err) {
      setFieldError(err instanceof Error ? err.message : "Disable failed");
    } finally {
      setBusy(false);
    }
  };

  const downloadBackupCodes = () => {
    const blob = new Blob([backupCodes.join("\n") + "\n"], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "orbit-2fa-backup-codes.txt";
    a.click();
    URL.revokeObjectURL(url);
  };

  return (
    <section className="acct-card">
      <div className="acct-card-header">
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <ShieldCheck size={16} color="var(--accent-brand)" aria-hidden="true" />
          <h2 className="acct-card-title">TWO-FACTOR AUTHENTICATION (2FA)</h2>
        </div>
        <span className={`pill ${enabled ? "pill-ok" : ""}`}>
          {enabled
            ? "Enabled (TOTP)"
            : step === "unsupported"
              ? "Available via Neon Auth 2FA"
              : "Not Enabled"}
        </span>
      </div>

      <div style={{ padding: "18px 22px", display: "grid", gap: 14 }}>
        {step === "unsupported" ? (
          <div style={{ fontSize: 13.5, color: "var(--ink-secondary)", lineHeight: 1.55 }}>
            Your Neon Auth branch has not enabled the Better Auth Two-Factor plugin yet.
            Enable <code className="mono">twoFactor</code> in the Neon Console under{" "}
            <strong>Auth &rarr; Plugins</strong>, then return here to scan your TOTP QR/URI and
            generate backup codes.
          </div>
        ) : !enabled && step === "idle" ? (
          <form onSubmit={startEnrollment} style={{ display: "grid", gap: 10, maxWidth: 420 }} noValidate>
            <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>
              Protect your ORBIT Cloud account with an authenticator app (1Password, Google Authenticator, or Authy).
            </p>
            <label style={{ display: "grid", gap: 4, fontSize: 12.5, color: "var(--ink-secondary)" }}>
              Confirm password to begin TOTP setup
              <input
                type="password"
                autoComplete="new-password"
                className="acct-input"
                placeholder="Account password"
                value={password}
                aria-invalid={Boolean(fieldError)}
                aria-describedby={fieldError ? "tfa-err" : undefined}
                onChange={(e) => {
                  setPassword(e.target.value);
                  setFieldError(null);
                }}
              />
            </label>
            {fieldError ? (
              <p id="tfa-err" className="field-error">
                {fieldError}
              </p>
            ) : null}
            <div>
              <button type="submit" className="acct-ivory-btn" disabled={busy}>
                <KeyRound size={14} aria-hidden="true" /> {busy ? "Starting..." : "Enable 2FA"}
              </button>
            </div>
          </form>
        ) : step === "enrolling" ? (
          <form onSubmit={verifyEnrollment} style={{ display: "grid", gap: 12, maxWidth: 480 }} noValidate>
            {totpUri ? (
              <div style={{ display: "grid", gap: 6 }}>
                <div style={{ fontSize: 12.5, color: "var(--ink-secondary)" }}>
                  Add this TOTP setup URI to your authenticator app:
                </div>
                <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                  <code
                    className="mono"
                    style={{
                      flex: 1,
                      fontSize: 11.5,
                      padding: "8px 10px",
                      background: "var(--bg-inset)",
                      border: "1px solid var(--border-hairline)",
                      borderRadius: 6,
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {totpUri}
                  </code>
                  <button
                    type="button"
                    className="acct-hairline-btn"
                    onClick={() => {
                      void navigator.clipboard?.writeText(totpUri).catch(() => undefined);
                      setCopiedUri(true);
                      setTimeout(() => setCopiedUri(false), 1800);
                    }}
                  >
                    {copiedUri ? <Check size={13} /> : <Copy size={13} />} {copiedUri ? "Copied" : "Copy"}
                  </button>
                </div>
              </div>
            ) : null}

            {backupCodes.length > 0 ? (
              <div style={{ display: "grid", gap: 6 }}>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <span style={{ fontSize: 12.5, color: "var(--ink-primary)", fontWeight: 600 }}>
                    One-Time Backup Codes (save securely)
                  </span>
                  <button type="button" className="acct-hairline-btn" onClick={downloadBackupCodes}>
                    <Download size={13} /> Download
                  </button>
                </div>
                <div
                  className="mono"
                  style={{
                    display: "grid",
                    gridTemplateColumns: "repeat(auto-fill, minmax(110px, 1fr))",
                    gap: 6,
                    padding: 10,
                    background: "var(--bg-inset)",
                    border: "1px solid var(--border-hairline)",
                    borderRadius: 6,
                    fontSize: 12,
                  }}
                >
                  {backupCodes.map((c) => (
                    <span key={c}>{c}</span>
                  ))}
                </div>
              </div>
            ) : null}

            <label style={{ display: "grid", gap: 4, fontSize: 12.5, color: "var(--ink-secondary)" }}>
              6-Digit Verification Code
              <input
                type="text"
                inputMode="numeric"
                maxLength={6}
                className="acct-input mono"
                placeholder="123456"
                value={totpCode}
                aria-invalid={Boolean(fieldError)}
                aria-describedby={fieldError ? "tfa-err" : undefined}
                onChange={(e) => {
                  setTotpCode(e.target.value);
                  setFieldError(null);
                }}
              />
            </label>
            {fieldError ? (
              <p id="tfa-err" className="field-error">
                {fieldError}
              </p>
            ) : null}
            <div style={{ display: "flex", gap: 8 }}>
              <button type="submit" className="acct-ivory-btn" disabled={busy}>
                {busy ? "Verifying..." : "Verify & Activate 2FA"}
              </button>
              <button
                type="button"
                className="acct-hairline-btn"
                onClick={() => {
                  setStep("idle");
                  setFieldError(null);
                }}
              >
                Cancel
              </button>
            </div>
          </form>
        ) : (
          <div style={{ display: "grid", gap: 10 }}>
            <div style={{ fontSize: 13.5, color: "var(--ink-secondary)" }}>
              TOTP two-factor authentication is active on your account.
            </div>
            {step === "disabling" ? (
              <form onSubmit={disableTwoFactor} style={{ display: "grid", gap: 10, maxWidth: 420 }} noValidate>
                <input
                  type="password"
                  autoComplete="new-password"
                  className="acct-input"
                  placeholder="Confirm password to disable 2FA"
                  value={password}
                  aria-invalid={Boolean(fieldError)}
                  aria-describedby={fieldError ? "tfa-err" : undefined}
                  onChange={(e) => {
                    setPassword(e.target.value);
                    setFieldError(null);
                  }}
                />
                {fieldError ? (
                  <p id="tfa-err" className="field-error">
                    {fieldError}
                  </p>
                ) : null}
                <div style={{ display: "flex", gap: 8 }}>
                  <button type="submit" className="acct-hairline-btn" disabled={busy}>
                    {busy ? "Disabling..." : "Confirm Disable"}
                  </button>
                  <button type="button" className="acct-hairline-btn" onClick={() => setStep("idle")}>
                    Cancel
                  </button>
                </div>
              </form>
            ) : (
              <div>
                <button type="button" className="acct-hairline-btn" onClick={() => setStep("disabling")}>
                  Disable 2FA
                </button>
              </div>
            )}
          </div>
        )}
      </div>
    </section>
  );
}
