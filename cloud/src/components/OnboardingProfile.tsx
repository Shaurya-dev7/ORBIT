import React, { useState } from "react";
import { Building2, LogOut, User } from "lucide-react";
import { OrbitB2BFooter } from "./OrbitB2BFooter";
import {
  COMPLIANCE_PRESETS,
  COUNTRIES,
  INDIAN_STATES,
  ORG_ROLES,
  TEAM_SIZES,
  buildUpsertProfilePayload,
  isPersonalEmailDomain,
  slugifyWorkspace,
  validateProfileField,
  validateProfileForm,
  type CompliancePreset,
  type ProfileFieldErrors,
  type ProfileFormValues,
} from "../lib/profileForm";

interface OnboardingProfileProps {
  email: string;
  initialFullName?: string;
  initialAccountType?: "individual" | "organization";
  siteBaseUrl: string;
  upsertProfile: (payload: Record<string, unknown>) => Promise<Record<string, unknown>>;
  onCompleted: (profile: Record<string, unknown>, fullName: string) => void;
  onSignOut: () => void;
}

export function OnboardingProfile({
  email,
  initialFullName = "",
  initialAccountType = "individual",
  siteBaseUrl,
  upsertProfile,
  onCompleted,
  onSignOut,
}: OnboardingProfileProps) {
  const defaultPrefix = (initialFullName.trim() || email.split("@")[0] || "My").split(" ")[0];

  const [values, setValues] = useState<ProfileFormValues>({
    account_type: initialAccountType,
    full_name: initialFullName || email.split("@")[0] || "",
    workspace_name: `${defaultPrefix}'s Workspace`,
    workspace_slug: "",
    organization_name: "",
    role_title: "founder",
    team_size: "2-10",
    country_code: "IN",
    state_code: "",
    billing_email: email,
    legal_entity_name: "",
    gstin: "",
    phone: "",
    billing_address: "",
    compliance_preset: "dpdp",
    consent_accepted: false,
  });

  const [workspaceEdited, setWorkspaceEdited] = useState(false);
  const [slugEdited, setSlugEdited] = useState(false);
  const [fieldErrors, setFieldErrors] = useState<ProfileFieldErrors>({});
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const isPersonalEmail = isPersonalEmailDomain(email);

  const updateField = <K extends keyof ProfileFormValues>(
    field: K,
    val: ProfileFormValues[K],
  ) => {
    setValues((prev) => {
      const next = { ...prev, [field]: val };
      if (fieldErrors[field]) {
        const err = validateProfileField(field, next, { requireConsent: true });
        setFieldErrors((pe) => ({ ...pe, [field]: err ?? undefined }));
      }
      return next;
    });
  };

  const handleBlur = (field: keyof ProfileFormValues) => {
    const err = validateProfileField(field, values, { requireConsent: true });
    setFieldErrors((prev) => ({ ...prev, [field]: err ?? undefined }));
  };

  const handleOrgNameChange = (val: string) => {
    setValues((prev) => {
      const next: ProfileFormValues = {
        ...prev,
        organization_name: val,
        workspace_name: workspaceEdited
          ? prev.workspace_name
          : val.trim()
            ? val
            : `${defaultPrefix}'s Workspace`,
        workspace_slug: slugEdited ? prev.workspace_slug : slugifyWorkspace(val),
      };
      return next;
    });
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const errs = validateProfileForm(values, { requireConsent: true });
    setFieldErrors(errs);
    const firstErr = Object.values(errs).find(Boolean);
    if (firstErr) {
      setSubmitError(firstErr);
      return;
    }

    setBusy(true);
    setSubmitError(null);
    try {
      const payload = buildUpsertProfilePayload(values, email, {
        includeConsent: true,
        applyCompliancePreset: values.compliance_preset !== "standard",
      });

      const data = (await upsertProfile(payload)) as {
        onboarding_completed?: boolean;
        profile?: Record<string, unknown>;
      };
      localStorage.setItem("orbit_cloud_full_name", values.full_name.trim());
      onCompleted(data.profile ?? {}, values.full_name.trim());
    } catch (err) {
      setSubmitError(err instanceof Error ? err.message : "Failed to save workspace profile");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="acct-shell">
      <header className="acct-topbar">
        <div className="acct-topbar-left">
          <div className="acct-brand-btn" style={{ cursor: "default" }}>
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
              <circle cx="12" cy="12" r="9.5" stroke="var(--ink-primary)" strokeWidth="1.5" />
              <circle cx="12" cy="12" r="5.2" stroke="var(--accent-brand)" strokeWidth="1.5" />
              <circle cx="12" cy="12" r="1.8" fill="var(--ink-primary)" />
            </svg>
            <span className="acct-brand-wordmark">ORBIT</span>
          </div>
          <span className="acct-topbar-divider" aria-hidden="true" />
          <span style={{ fontSize: 12, fontWeight: 600, letterSpacing: "0.1em", color: "var(--ink-muted)" }}>
            ONBOARDING
          </span>
        </div>

        <div className="acct-topbar-right">
          <span
            className="mono"
            style={{
              fontSize: 12,
              color: "var(--ink-muted)",
              padding: "4px 10px",
              borderRadius: 6,
              background: "var(--bg-surface)",
              border: "1px solid rgba(244, 234, 213, 0.1)",
            }}
          >
            {email}
          </span>
          <button type="button" className="acct-hairline-btn" onClick={onSignOut}>
            <LogOut size={13} aria-hidden="true" />
            <span>SIGN OUT</span>
          </button>
        </div>
      </header>

      <main className="acct-main">
        <div className="acct-main-inner">
          <div>
            <div className="acct-eyebrow">SETUP YOUR ACCOUNT</div>
            <h1 className="acct-display-title">CREATE PROFILE</h1>
            <p className="acct-subtitle">
              Configure your ORBIT Cloud identity and workspace before minting API keys. Fields marked with{" "}
              <span style={{ color: "var(--status-danger)", fontWeight: 700 }}>*</span> are required.
            </p>
          </div>

          <form onSubmit={handleSubmit} noValidate style={{ display: "grid", gap: 20 }}>
            {/* Card 1: Account Type */}
            <section className="acct-card" aria-label="Account Type">
              <div className="acct-card-header">
                <h2 className="acct-card-title">ACCOUNT TYPE</h2>
              </div>
              <div
                role="radiogroup"
                aria-label="Account Type"
                style={{
                  padding: "18px 22px",
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fit, minmax(230px, 1fr))",
                  gap: 12,
                }}
              >
                <button
                  type="button"
                  role="radio"
                  aria-checked={values.account_type === "individual"}
                  onClick={() => updateField("account_type", "individual")}
                  className="onboarding-type-btn"
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 6 }}>
                    <User size={17} color="var(--accent-brand)" strokeWidth={1.6} aria-hidden="true" />
                    <strong style={{ fontSize: 14.5, color: "var(--ink-primary)" }}>Individual</strong>
                  </div>
                  <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)", lineHeight: 1.5 }}>
                    Solo developer, researcher, or indie builder. Upgrade anytime without losing keys or credits.
                  </p>
                </button>

                <button
                  type="button"
                  role="radio"
                  aria-checked={values.account_type === "organization"}
                  onClick={() => updateField("account_type", "organization")}
                  className="onboarding-type-btn"
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 6 }}>
                    <Building2 size={17} color="var(--accent-brand)" strokeWidth={1.6} aria-hidden="true" />
                    <strong style={{ fontSize: 14.5, color: "var(--ink-primary)" }}>Organization</strong>
                  </div>
                  <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)", lineHeight: 1.5 }}>
                    Startup, agency, or enterprise engineering team with RBAC members and GST invoicing.
                  </p>
                </button>
              </div>
            </section>

            {/* Card 2: Workspace & Identity Details */}
            <section className="acct-card" aria-label="Workspace and Identity Details">
              <div className="acct-card-header">
                <h2 className="acct-card-title">WORKSPACE &amp; IDENTITY DETAILS</h2>
              </div>

              <div className="acct-kv-list">
                <div className="acct-kv-row">
                  <label className="acct-kv-label" htmlFor="onb-fullname">
                    FULL NAME <span style={{ color: "var(--status-danger)" }}>*</span>
                  </label>
                  <div className="acct-kv-value">
                    <input
                      id="onb-fullname"
                      name="full_name"
                      autoComplete="name"
                      className="acct-input"
                      type="text"
                      required
                      aria-required="true"
                      aria-invalid={Boolean(fieldErrors.full_name)}
                      aria-describedby={fieldErrors.full_name ? "onb-fullname-err" : undefined}
                      value={values.full_name}
                      onChange={(e) => updateField("full_name", e.target.value)}
                      onBlur={() => handleBlur("full_name")}
                      placeholder="Ada Lovelace"
                    />
                    {fieldErrors.full_name && (
                      <p id="onb-fullname-err" className="acct-field-error">
                        {fieldErrors.full_name}
                      </p>
                    )}
                  </div>
                </div>

                <div className="acct-kv-row">
                  <label className="acct-kv-label" htmlFor="onb-email">
                    EMAIL
                  </label>
                  <div className="acct-kv-value">
                    <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                      <input
                        id="onb-email"
                        name="email"
                        autoComplete="email"
                        className="acct-input"
                        type="email"
                        readOnly
                        value={email}
                        style={{ flex: 1, minWidth: 200, opacity: 0.78, cursor: "not-allowed" }}
                      />
                      <span className="badge" style={{ cursor: "default" }}>
                        Verified
                      </span>
                    </div>
                  </div>
                </div>

                {values.account_type === "organization" && (
                  <>
                    {isPersonalEmail && (
                      <div
                        style={{
                          margin: "12px 22px 0",
                          padding: "10px 14px",
                          borderRadius: 8,
                          background: "rgba(229, 169, 92, 0.10)",
                          border: "1px solid rgba(229, 169, 92, 0.28)",
                          fontSize: 13,
                          color: "var(--ink-primary)",
                        }}
                      >
                        Personal email is fine — you can add a company billing email for GST invoices.
                      </div>
                    )}

                    <div className="acct-kv-row">
                      <label className="acct-kv-label" htmlFor="onb-org">
                        ORGANIZATION <span style={{ color: "var(--status-danger)" }}>*</span>
                      </label>
                      <div className="acct-kv-value">
                        <input
                          id="onb-org"
                          name="organization_name"
                          autoComplete="organization"
                          className="acct-input"
                          type="text"
                          required
                          aria-required="true"
                          aria-invalid={Boolean(fieldErrors.organization_name)}
                          aria-describedby={fieldErrors.organization_name ? "onb-org-err" : undefined}
                          value={values.organization_name}
                          onChange={(e) => handleOrgNameChange(e.target.value)}
                          onBlur={() => handleBlur("organization_name")}
                          placeholder="Acme FinTech Pvt Ltd"
                        />
                        {fieldErrors.organization_name && (
                          <p id="onb-org-err" className="acct-field-error">
                            {fieldErrors.organization_name}
                          </p>
                        )}
                      </div>
                    </div>

                    <div className="acct-kv-row">
                      <label className="acct-kv-label" htmlFor="onb-role">
                        YOUR ROLE <span style={{ color: "var(--status-danger)" }}>*</span>
                      </label>
                      <div className="acct-kv-value">
                        <select
                          id="onb-role"
                          name="role_title"
                          className="acct-input"
                          required
                          aria-required="true"
                          value={values.role_title}
                          onChange={(e) => updateField("role_title", e.target.value)}
                        >
                          {ORG_ROLES.map((r) => (
                            <option key={r.value} value={r.value}>
                              {r.label}
                            </option>
                          ))}
                        </select>
                      </div>
                    </div>

                    <div className="acct-kv-row">
                      <label className="acct-kv-label" htmlFor="onb-team">
                        TEAM SIZE <span style={{ color: "var(--status-danger)" }}>*</span>
                      </label>
                      <div className="acct-kv-value">
                        <select
                          id="onb-team"
                          name="team_size"
                          className="acct-input"
                          required
                          aria-required="true"
                          value={values.team_size}
                          onChange={(e) => updateField("team_size", e.target.value)}
                        >
                          {TEAM_SIZES.map((s) => (
                            <option key={s} value={s}>
                              {s} engineers
                            </option>
                          ))}
                        </select>
                      </div>
                    </div>
                  </>
                )}

                <div className="acct-kv-row">
                  <label className="acct-kv-label" htmlFor="onb-wsname">
                    WORKSPACE <span style={{ color: "var(--status-danger)" }}>*</span>
                  </label>
                  <div className="acct-kv-value">
                    <input
                      id="onb-wsname"
                      name="workspace_name"
                      className="acct-input"
                      type="text"
                      required
                      aria-required="true"
                      aria-invalid={Boolean(fieldErrors.workspace_name)}
                      aria-describedby={fieldErrors.workspace_name ? "onb-wsname-err" : undefined}
                      value={values.workspace_name}
                      onChange={(e) => {
                        setWorkspaceEdited(true);
                        updateField("workspace_name", e.target.value);
                      }}
                      onBlur={() => handleBlur("workspace_name")}
                    />
                    {fieldErrors.workspace_name && (
                      <p id="onb-wsname-err" className="acct-field-error">
                        {fieldErrors.workspace_name}
                      </p>
                    )}
                  </div>
                </div>

                <div className="acct-kv-row">
                  <label className="acct-kv-label" htmlFor="onb-slug">
                    WORKSPACE SLUG
                  </label>
                  <div className="acct-kv-value">
                    <input
                      id="onb-slug"
                      name="workspace_slug"
                      className="acct-input mono"
                      type="text"
                      aria-invalid={Boolean(fieldErrors.workspace_slug)}
                      aria-describedby={fieldErrors.workspace_slug ? "onb-slug-err" : undefined}
                      value={values.workspace_slug}
                      onChange={(e) => {
                        setSlugEdited(true);
                        updateField("workspace_slug", slugifyWorkspace(e.target.value));
                      }}
                      onBlur={() => handleBlur("workspace_slug")}
                      placeholder="acme-fintech"
                    />
                    {fieldErrors.workspace_slug && (
                      <p id="onb-slug-err" className="acct-field-error">
                        {fieldErrors.workspace_slug}
                      </p>
                    )}
                  </div>
                </div>

                <div className="acct-kv-row">
                  <label className="acct-kv-label" htmlFor="onb-country">
                    COUNTRY <span style={{ color: "var(--status-danger)" }}>*</span>
                  </label>
                  <div className="acct-kv-value">
                    <select
                      id="onb-country"
                      name="country_code"
                      autoComplete="country"
                      className="acct-input"
                      required
                      aria-required="true"
                      value={values.country_code}
                      onChange={(e) => {
                        const code = e.target.value;
                        setValues((prev) => ({
                          ...prev,
                          country_code: code,
                          state_code: code === "IN" ? prev.state_code : "",
                        }));
                      }}
                    >
                      {COUNTRIES.map((c) => (
                        <option key={c.code} value={c.code}>
                          {c.label}
                        </option>
                      ))}
                    </select>
                  </div>
                </div>

                <div className="acct-kv-row">
                  <label className="acct-kv-label" htmlFor="onb-state">
                    STATE / REGION{" "}
                    {values.country_code === "IN" && <span style={{ color: "var(--status-danger)" }}>*</span>}
                  </label>
                  <div className="acct-kv-value">
                    {values.country_code === "IN" ? (
                      <select
                        id="onb-state"
                        name="state_code"
                        className="acct-input"
                        required
                        aria-required="true"
                        aria-invalid={Boolean(fieldErrors.state_code)}
                        aria-describedby={fieldErrors.state_code ? "onb-state-err" : undefined}
                        value={values.state_code}
                        onChange={(e) => updateField("state_code", e.target.value)}
                        onBlur={() => handleBlur("state_code")}
                      >
                        <option value="">Select Indian State / UT</option>
                        {INDIAN_STATES.map((st) => (
                          <option key={st} value={st}>
                            {st}
                          </option>
                        ))}
                      </select>
                    ) : (
                      <input
                        id="onb-state"
                        name="state_code"
                        className="acct-input"
                        type="text"
                        value={values.state_code}
                        onChange={(e) => updateField("state_code", e.target.value)}
                        placeholder="California / London / Singapore"
                      />
                    )}
                    {fieldErrors.state_code && (
                      <p id="onb-state-err" className="acct-field-error">
                        {fieldErrors.state_code}
                      </p>
                    )}
                  </div>
                </div>
              </div>

              <details
                style={{
                  borderTop: "1px solid var(--border-hairline)",
                  padding: "14px 22px",
                  background: "var(--bg-inset)",
                }}
              >
                <summary style={{ cursor: "pointer", fontSize: 13, fontWeight: 600, color: "var(--ink-primary)" }}>
                  Optional Billing &amp; GSTIN Details (add now or later)
                </summary>
                <div
                  style={{
                    marginTop: 14,
                    display: "grid",
                    gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
                    gap: 14,
                  }}
                >
                  <div>
                    <label className="field-label" htmlFor="onb-bemail">
                      Billing Email
                    </label>
                    <input
                      id="onb-bemail"
                      name="billing_email"
                      autoComplete="email"
                      className="acct-input"
                      type="email"
                      aria-invalid={Boolean(fieldErrors.billing_email)}
                      value={values.billing_email}
                      onChange={(e) => updateField("billing_email", e.target.value)}
                      onBlur={() => handleBlur("billing_email")}
                    />
                    {fieldErrors.billing_email && (
                      <p className="acct-field-error">{fieldErrors.billing_email}</p>
                    )}
                  </div>
                  <div>
                    <label className="field-label" htmlFor="onb-legal">
                      Legal Entity Name
                    </label>
                    <input
                      id="onb-legal"
                      name="legal_entity_name"
                      className="acct-input"
                      type="text"
                      value={values.legal_entity_name}
                      onChange={(e) => updateField("legal_entity_name", e.target.value)}
                      placeholder="Acme Systems Pvt Ltd"
                    />
                  </div>
                  <div>
                    <label className="field-label" htmlFor="onb-gstin">
                      15-Char Indian GSTIN
                    </label>
                    <input
                      id="onb-gstin"
                      name="gstin"
                      className="acct-input mono"
                      type="text"
                      maxLength={15}
                      aria-invalid={Boolean(fieldErrors.gstin)}
                      aria-describedby={fieldErrors.gstin ? "onb-gstin-err" : undefined}
                      value={values.gstin}
                      onChange={(e) => updateField("gstin", e.target.value.toUpperCase())}
                      onBlur={() => handleBlur("gstin")}
                      placeholder="21ABCDE1234F1Z5"
                    />
                    {fieldErrors.gstin && (
                      <p id="onb-gstin-err" className="acct-field-error">
                        {fieldErrors.gstin}
                      </p>
                    )}
                  </div>
                  <div>
                    <label className="field-label" htmlFor="onb-phone">
                      Phone Number
                    </label>
                    <input
                      id="onb-phone"
                      name="phone"
                      autoComplete="tel"
                      className="acct-input mono"
                      type="tel"
                      value={values.phone}
                      onChange={(e) => updateField("phone", e.target.value)}
                      placeholder="+91 98765 43210"
                    />
                  </div>
                  <div style={{ gridColumn: "1 / -1" }}>
                    <label className="field-label" htmlFor="onb-addr">
                      Billing Address
                    </label>
                    <input
                      id="onb-addr"
                      name="billing_address"
                      autoComplete="street-address"
                      className="acct-input"
                      type="text"
                      value={values.billing_address}
                      onChange={(e) => updateField("billing_address", e.target.value)}
                      placeholder="Street, City, State, PIN"
                    />
                  </div>
                </div>
              </details>
            </section>

            {/* Card 3: Guardrails & DPDP Consent */}
            <section className="acct-card" aria-label="Guardrails and DPDP Consent">
              <div className="acct-card-header">
                <h2 className="acct-card-title">GUARDRAILS &amp; DPDP CONSENT</h2>
              </div>

              <div className="acct-kv-list">
                <div className="acct-kv-row">
                  <label className="acct-kv-label" htmlFor="onb-preset">
                    PII COMPLIANCE PRESET
                  </label>
                  <div className="acct-kv-value">
                    <select
                      id="onb-preset"
                      name="compliance_preset"
                      className="acct-input"
                      value={values.compliance_preset}
                      onChange={(e) =>
                        updateField("compliance_preset", e.target.value as CompliancePreset)
                      }
                    >
                      {COMPLIANCE_PRESETS.map((p) => (
                        <option key={p.value} value={p.value}>
                          {p.label}
                        </option>
                      ))}
                    </select>
                  </div>
                </div>

                <div style={{ padding: "16px 22px" }}>
                  <label
                    style={{
                      display: "flex",
                      alignItems: "flex-start",
                      gap: 12,
                      cursor: "pointer",
                      fontSize: 13.5,
                      lineHeight: 1.55,
                      color: "var(--ink-primary)",
                    }}
                  >
                    <input
                      type="checkbox"
                      checked={values.consent_accepted}
                      onChange={(e) => updateField("consent_accepted", e.target.checked)}
                      required
                      aria-required="true"
                      style={{ marginTop: 3, accentColor: "var(--accent-brand)" }}
                    />
                    <span>
                      <span style={{ color: "var(--status-danger)", fontWeight: 700 }} aria-hidden="true">
                        *{" "}
                      </span>
                      <strong>DPDP Rule 3 Consent (v2026-12-v1):</strong> I consent to ORBIT processing my account email, workspace metadata, and billing records for authentication, agent execution telemetry, and security/GST auditing under the{" "}
                      <a href={`${siteBaseUrl}/terms/`} target="_blank" rel="noreferrer">
                        Terms of Service
                      </a>{" "}
                      and{" "}
                      <a href={`${siteBaseUrl}/privacy/`} target="_blank" rel="noreferrer">
                        Privacy Policy
                      </a>
                      .
                    </span>
                  </label>
                  {fieldErrors.consent_accepted && (
                    <p className="acct-field-error" style={{ marginLeft: 30 }}>
                      {fieldErrors.consent_accepted}
                    </p>
                  )}
                </div>
              </div>
            </section>

            {submitError && (
              <div
                role="alert"
                style={{
                  padding: "12px 16px",
                  borderRadius: 8,
                  background: "rgba(248, 113, 113, 0.10)",
                  border: "1px solid rgba(248, 113, 113, 0.35)",
                  color: "var(--status-danger)",
                  fontSize: 13.5,
                }}
              >
                {submitError}
              </div>
            )}

            <button
              type="submit"
              className="acct-solid-btn"
              disabled={busy}
              style={{ minHeight: 48, fontSize: 12.5, width: "100%" }}
            >
              <span>{busy ? "CREATING WORKSPACE..." : "COMPLETE SETUP & ENTER CONSOLE"}</span>
            </button>
          </form>
        </div>
      </main>
      <OrbitB2BFooter siteBaseUrl={siteBaseUrl} />
    </div>
  );
}
