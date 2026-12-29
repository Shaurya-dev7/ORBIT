import React, { useEffect, useRef, useState } from "react";
import { Check, Copy, Lock, ShieldCheck, Trash2, Upload } from "lucide-react";
import { useToast } from "./ToastProvider";
import { useUndoableAction } from "../lib/useUndoableAction";
import {
  COMPLIANCE_PRESETS,
  COUNTRIES,
  INDIAN_STATES,
  ORG_ROLES,
  TEAM_SIZES,
  buildUpsertProfilePayload,
  slugifyWorkspace,
  validateProfileField,
  validateProfileForm,
  type AccountType,
  type CompliancePreset,
  type ProfileFieldErrors,
  type ProfileFormValues,
} from "../lib/profileForm";

export interface ProfileSettingsData {
  tenant_id: string;
  email: string;
  auth_provider?: string;
  avatar_url?: string | null;
  member_count?: number;
  full_name: string;
  account_type: AccountType;
  workspace_name: string;
  workspace_slug: string;
  organization_name: string;
  role_title: string;
  team_size: string;
  compliance_preset: string;
  country_code: string;
  state_code: string;
  legal_entity_name: string;
  gstin: string;
  billing_email: string;
  phone: string;
  billing_address: string;
  consent_version?: string;
  consented_at?: string;
}

interface ProfileSettingsViewProps {
  initial: ProfileSettingsData;
  piiShieldEnabled: boolean;
  upsertProfile: (payload: Record<string, unknown>) => Promise<Record<string, unknown>>;
  onSaved: (updated: Record<string, unknown>, fullName: string) => void;
  onSignOut: () => void;
  onOpenPrivacy?: () => void;
  onDirtyChange?: (dirty: boolean) => void;
}

function toFormValues(d: ProfileSettingsData): ProfileFormValues {
  return {
    account_type: d.account_type,
    full_name: d.full_name,
    workspace_name: d.workspace_name,
    workspace_slug: d.workspace_slug,
    organization_name: d.organization_name,
    role_title: d.role_title || "founder",
    team_size: d.team_size || "2-10",
    country_code: d.country_code || "IN",
    state_code: d.state_code || "",
    billing_email: d.billing_email || d.email,
    legal_entity_name: d.legal_entity_name || "",
    gstin: d.gstin || "",
    phone: d.phone || "",
    billing_address: d.billing_address || "",
    compliance_preset: (d.compliance_preset as CompliancePreset) || "dpdp",
    consent_accepted: true,
  };
}

export function ProfileSettingsView({
  initial,
  piiShieldEnabled,
  upsertProfile,
  onSaved,
  onSignOut: _onSignOut,
  onOpenPrivacy,
  onDirtyChange,
}: ProfileSettingsViewProps) {
  const [values, setValues] = useState<ProfileFormValues>(() => toFormValues(initial));
  const [editingDetails, setEditingDetails] = useState(false);
  const [editingBilling, setEditingBilling] = useState(false);
  const [detailsErrors, setDetailsErrors] = useState<ProfileFieldErrors>({});
  const [billingErrors, setBillingErrors] = useState<ProfileFieldErrors>({});
  const [busySection, setBusySection] = useState<"details" | "billing" | "shield" | "avatar" | null>(null);
  const [statusBanner, setStatusBanner] = useState<string | null>(null);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [copiedTenant, setCopiedTenant] = useState(false);
  const [avatarPreview, setAvatarPreview] = useState<string | null>(initial.avatar_url || null);
  const [shieldOn, setShieldOn] = useState<boolean>(piiShieldEnabled);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const { pushToast } = useToast();
  const runUndoable = useUndoableAction();

  const initialKey = JSON.stringify(initial);
  const lastInitialKeyRef = useRef(initialKey);

  useEffect(() => {
    if (lastInitialKeyRef.current !== initialKey) {
      lastInitialKeyRef.current = initialKey;
      setValues(toFormValues(initial));
      setAvatarPreview(initial.avatar_url || null);
    }
  }, [initial, initialKey]);

  useEffect(() => {
    setShieldOn(piiShieldEnabled);
  }, [piiShieldEnabled]);

  const memberCount = initial.member_count ?? 1;
  const downgradeLocked = initial.account_type === "organization" && memberCount > 1;

  const detailsDirty =
    values.account_type !== initial.account_type ||
    values.full_name !== initial.full_name ||
    values.workspace_name !== initial.workspace_name ||
    values.workspace_slug !== initial.workspace_slug ||
    values.organization_name !== initial.organization_name ||
    values.role_title !== (initial.role_title || "founder") ||
    values.team_size !== (initial.team_size || "2-10");

  const billingDirty =
    values.country_code !== (initial.country_code || "IN") ||
    values.state_code !== (initial.state_code || "") ||
    values.legal_entity_name !== (initial.legal_entity_name || "") ||
    values.gstin !== (initial.gstin || "") ||
    values.billing_email !== (initial.billing_email || initial.email) ||
    values.phone !== (initial.phone || "") ||
    values.billing_address !== (initial.billing_address || "");

  useEffect(() => {
    onDirtyChange?.((editingDetails && detailsDirty) || (editingBilling && billingDirty));
  }, [editingDetails, detailsDirty, editingBilling, billingDirty, onDirtyChange]);

  const cancelDetails = () => {
    if (detailsDirty && !window.confirm("Discard unsaved identity & workspace changes?")) {
      return;
    }
    setValues((prev) => ({
      ...prev,
      account_type: initial.account_type,
      full_name: initial.full_name,
      workspace_name: initial.workspace_name,
      workspace_slug: initial.workspace_slug,
      organization_name: initial.organization_name,
      role_title: initial.role_title || "founder",
      team_size: initial.team_size || "2-10",
    }));
    setDetailsErrors({});
    setEditingDetails(false);
  };

  const cancelBilling = () => {
    if (billingDirty && !window.confirm("Discard unsaved billing & tax changes?")) {
      return;
    }
    setValues((prev) => ({
      ...prev,
      country_code: initial.country_code || "IN",
      state_code: initial.state_code || "",
      legal_entity_name: initial.legal_entity_name || "",
      gstin: initial.gstin || "",
      billing_email: initial.billing_email || initial.email,
      phone: initial.phone || "",
      billing_address: initial.billing_address || "",
    }));
    setBillingErrors({});
    setEditingBilling(false);
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (editingDetails) cancelDetails();
      else if (editingBilling) cancelBilling();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const persistPatch = async (
    payload: Record<string, unknown>,
    section: "details" | "billing" | "shield" | "avatar",
    successMessage: string,
    fullNameForSave?: string,
  ) => {
    setBusySection(section);
    setStatusBanner(null);
    setErrorBanner(null);
    try {
      const data = (await upsertProfile(payload)) as {
        profile?: Record<string, unknown>;
      };
      const resolvedName = (fullNameForSave ?? values.full_name).trim();
      if (resolvedName) {
        localStorage.setItem("orbit_cloud_full_name", resolvedName);
      }
      setStatusBanner(successMessage);
      onSaved(data.profile ?? {}, resolvedName);
      return true;
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Failed to update profile";
      setErrorBanner(msg);
      pushToast({ title: msg, variant: "error" });
      return false;
    } finally {
      setBusySection(null);
    }
  };

  const focusFirstInvalid = () => {
    setTimeout(() => {
      const el = document.querySelector<HTMLElement>('[aria-invalid="true"]');
      el?.focus();
    }, 0);
  };

  const handleSaveDetails = async (e: React.FormEvent) => {
    e.preventDefault();
    const errs = validateProfileForm(values, {
      fields: [
        "full_name",
        "workspace_name",
        "workspace_slug",
        "organization_name",
        "role_title",
        "team_size",
      ],
    });
    setDetailsErrors(errs);
    if (Object.values(errs).some(Boolean)) {
      focusFirstInvalid();
      return;
    }
    const isOrg = values.account_type === "organization";
    const prevSnapshot: Record<string, unknown> = {
      account_type: initial.account_type,
      display_name: initial.full_name,
      workspace_name: initial.workspace_name,
      workspace_slug: initial.workspace_slug || undefined,
      organization_name: initial.account_type === "organization" ? initial.organization_name : undefined,
      role_title: initial.account_type === "organization" ? initial.role_title : undefined,
      team_size: initial.account_type === "organization" ? initial.team_size : undefined,
    };
    const nextSnapshot: Record<string, unknown> = {
      account_type: values.account_type,
      display_name: values.full_name.trim(),
      workspace_name: values.workspace_name.trim(),
      workspace_slug: values.workspace_slug.trim().toLowerCase() || undefined,
      organization_name: isOrg ? values.organization_name.trim() : undefined,
      role_title: isOrg ? values.role_title.trim() : undefined,
      team_size: isOrg ? values.team_size.trim() : undefined,
    };
    let ok = false;
    await runUndoable({
      label: "Profile saved",
      execute: async () => {
        ok = await persistPatch(nextSnapshot, "details", "Profile saved", values.full_name);
        if (!ok) throw new Error("Failed to save profile");
      },
      undo: async () => {
        await persistPatch(prevSnapshot, "details", "Profile restored", initial.full_name);
      },
      undoSuccessLabel: "Profile edits reverted.",
    }).catch(() => undefined);
    if (ok) setEditingDetails(false);
  };

  const handleSaveBilling = async (e: React.FormEvent) => {
    e.preventDefault();
    const errs = validateProfileForm(values, {
      fields: [
        "country_code",
        "state_code",
        "legal_entity_name",
        "gstin",
        "billing_email",
        "phone",
        "billing_address",
      ],
    });
    setBillingErrors(errs);
    if (Object.values(errs).some(Boolean)) {
      focusFirstInvalid();
      return;
    }
    const prevBilling = buildUpsertProfilePayload(toFormValues(initial), initial.email, {
      includeConsent: false,
      applyCompliancePreset: false,
    }).billing;
    const fullPayload = buildUpsertProfilePayload(values, initial.email, {
      includeConsent: false,
      applyCompliancePreset: false,
    });
    let ok = false;
    await runUndoable({
      label: "Billing & tax profile updated",
      execute: async () => {
        ok = await persistPatch(
          { billing: fullPayload.billing },
          "billing",
          "Billing & tax profile updated",
        );
        if (!ok) throw new Error("Failed to update billing");
      },
      undo: async () => {
        await persistPatch({ billing: prevBilling }, "billing", "Billing details restored");
      },
      undoSuccessLabel: "Billing edits reverted.",
    }).catch(() => undefined);
    if (ok) setEditingBilling(false);
  };

  const activePresetLabel =
    COMPLIANCE_PRESETS.find((p) => p.value === values.compliance_preset)?.label ?? "India DPDP";

  const handleToggleShield = async () => {
    const prev = shieldOn;
    const nextOn = !prev;
    const prevPreset: CompliancePreset = prev
      ? values.compliance_preset !== "standard"
        ? values.compliance_preset
        : "dpdp"
      : "standard";
    const nextPreset: CompliancePreset = nextOn
      ? values.compliance_preset !== "standard"
        ? values.compliance_preset
        : "dpdp"
      : "standard";
    setShieldOn(nextOn);
    const label = nextOn ? `${activePresetLabel} PII Shield enabled` : "PII Shield turned off";
    await runUndoable({
      label,
      execute: async () => {
        const ok = await persistPatch(
          { compliance_preset: nextPreset, apply_compliance_preset: true },
          "shield",
          label,
        );
        if (!ok) {
          setShieldOn(prev);
          throw new Error("Failed to update PII Shield");
        }
      },
      undo: async () => {
        setShieldOn(prev);
        await persistPatch(
          { compliance_preset: prevPreset, apply_compliance_preset: true },
          "shield",
          prev ? `${activePresetLabel} PII Shield restored` : "PII Shield restored",
        );
      },
      undoSuccessLabel: "PII Shield setting reverted.",
    }).catch(() => {
      setShieldOn(prev);
    });
  };

  const handleAvatarFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    if (!["image/png", "image/jpeg", "image/webp"].includes(file.type)) {
      setErrorBanner("Choose a PNG, JPEG, or WebP image.");
      return;
    }
    if (file.size > 4 * 1024 * 1024) {
      setErrorBanner("Source image must be 4 MB or smaller.");
      return;
    }
    try {
      const bitmapUrl = URL.createObjectURL(file);
      const img = await new Promise<HTMLImageElement>((resolve, reject) => {
        const el = new Image();
        el.onload = () => resolve(el);
        el.onerror = () => reject(new Error("Could not decode image file"));
        el.src = bitmapUrl;
      });
      URL.revokeObjectURL(bitmapUrl);

      const canvas = document.createElement("canvas");
      canvas.width = 256;
      canvas.height = 256;
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("Canvas 2D context unavailable");
      const side = Math.min(img.width, img.height);
      const sx = Math.floor((img.width - side) / 2);
      const sy = Math.floor((img.height - side) / 2);
      ctx.drawImage(img, sx, sy, side, side, 0, 0, 256, 256);

      let dataUrl = canvas.toDataURL("image/webp", 0.82);
      if (!dataUrl.startsWith("data:image/webp") || dataUrl.length > 120_000) {
        dataUrl = canvas.toDataURL("image/jpeg", 0.8);
      }
      if (dataUrl.length > 120_000) {
        setErrorBanner("Compressed avatar still exceeds 90 KB limit. Choose a simpler image.");
        return;
      }

      const prevAvatar = avatarPreview;
      setAvatarPreview(dataUrl);
      const ok = await persistPatch({ avatar_url: dataUrl }, "avatar", "Avatar updated");
      if (!ok) {
        setAvatarPreview(prevAvatar);
      }
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : "Failed to process avatar image");
    }
  };

  const handleClearAvatar = async () => {
    const prevAvatar = avatarPreview;
    setAvatarPreview(null);
    const ok = await persistPatch({ clear_avatar: true }, "avatar", "Avatar removed");
    if (!ok) {
      setAvatarPreview(prevAvatar);
    }
  };

  const initials =
    (values.full_name || initial.email || "OR")
      .trim()
      .split(/\s+/)
      .slice(0, 2)
      .map((p) => p[0]?.toUpperCase() ?? "")
      .join("") || "OR";

  const countryLabel =
    COUNTRIES.find((c) => c.code === values.country_code)?.label ?? values.country_code;
  const roleLabel =
    ORG_ROLES.find((r) => r.value === values.role_title)?.label ?? values.role_title;

  return (
    <div style={{ display: "grid", gap: 22 }}>
      <div>
        <h1 style={{ margin: 0, fontSize: "1.55rem", fontWeight: 650, letterSpacing: "-0.02em", color: "var(--ink-primary)" }}>
          Profile
        </h1>
        <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
          How your identity and workspace appear across ORBIT Cloud.
        </p>
      </div>

      <div aria-live="polite" style={{ display: statusBanner || errorBanner ? "block" : "none" }}>
        {statusBanner && (
          <div className="console-banner-ok" style={{ fontWeight: 600 }}>
            {statusBanner}
          </div>
        )}
        {errorBanner && (
          <div role="alert" className="console-banner-err">
            {errorBanner}
          </div>
        )}
      </div>

      {/* Card 1 — Identity Banner Card */}
      <section className="acct-card" aria-label="Account Identity Banner">
        <div
          style={{
            padding: "20px 22px",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 16,
            flexWrap: "wrap",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 16, minWidth: 0 }}>
            <div
              style={{
                width: 56,
                height: 56,
                borderRadius: "50%",
                border: "1px solid rgba(229, 169, 92, 0.5)",
                background: "var(--bg-elevated)",
                color: "var(--ink-primary)",
                display: "grid",
                placeItems: "center",
                fontWeight: 700,
                fontSize: 18,
                overflow: "hidden",
                flexShrink: 0,
              }}
            >
              {avatarPreview ? (
                <img src={avatarPreview} alt="" style={{ width: "100%", height: "100%", objectFit: "cover" }} />
              ) : (
                initials
              )}
            </div>

            <div style={{ minWidth: 0 }}>
              <div style={{ fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
                {values.full_name.trim() || initial.email}
              </div>
              <div
                className="mono"
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 8,
                  flexWrap: "wrap",
                  marginTop: 3,
                  fontSize: 12.5,
                  color: "var(--ink-muted)",
                }}
              >
                <span>{initial.email}</span>
                <span aria-hidden="true">·</span>
                <span>{initial.tenant_id}</span>
                <button
                  type="button"
                  aria-label="Copy tenant ID"
                  onClick={() => {
                    navigator.clipboard?.writeText(initial.tenant_id);
                    setCopiedTenant(true);
                    window.setTimeout(() => setCopiedTenant(false), 1500);
                  }}
                  style={{
                    background: "transparent",
                    border: 0,
                    color: copiedTenant ? "var(--status-ok)" : "var(--ink-muted)",
                    cursor: "pointer",
                    display: "inline-flex",
                    alignItems: "center",
                    padding: 2,
                  }}
                >
                  {copiedTenant ? <Check size={13} /> : <Copy size={13} />}
                </button>
              </div>
              {avatarPreview ? (
                <button
                  type="button"
                  className="acct-hairline-btn"
                  disabled={busySection === "avatar"}
                  onClick={() => void handleClearAvatar()}
                  title="Remove custom avatar"
                >
                  <Trash2 size={12} aria-hidden="true" />
                  <span>Remove</span>
                </button>
              ) : null}
            </div>
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <input
              ref={fileInputRef}
              type="file"
              accept="image/png,image/jpeg,image/webp"
              style={{ display: "none" }}
              onChange={(e) => void handleAvatarFile(e)}
            />
            <button
              type="button"
              className="btn"
              style={{ minHeight: 34, fontSize: 12.5, padding: "0 12px" }}
              disabled={busySection === "avatar"}
              onClick={() => fileInputRef.current?.click()}
            >
              <Upload size={13} aria-hidden="true" />
              <span>{busySection === "avatar" ? "Uploading…" : "Upload photo"}</span>
            </button>
          </div>
        </div>
      </section>

      {/* Card 2 — Identity & Workspace Details (View <-> Inline Edit) */}
      <section className="acct-card" aria-label="Profile Details">
        <form onSubmit={handleSaveDetails} noValidate>
          <div className="acct-card-header">
            <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
              Workspace &amp; account
            </h2>
            {!editingDetails ? (
              <button
                type="button"
                className="btn"
                style={{ minHeight: 32, fontSize: 12.5, padding: "0 12px" }}
                onClick={() => setEditingDetails(true)}
              >
                Edit details
              </button>
            ) : (
              <div style={{ display: "flex", gap: 8 }}>
                <button type="button" className="acct-hairline-btn" onClick={cancelDetails}>
                  CANCEL
                </button>
                <button
                  type="submit"
                  className="acct-solid-btn"
                  disabled={!detailsDirty || busySection === "details"}
                >
                  {busySection === "details" ? "SAVING..." : "SAVE CHANGES"}
                </button>
              </div>
            )}
          </div>

          <div className="acct-kv-list">
            <div className="acct-kv-row">
              <div className="acct-kv-label">ACCOUNT TYPE</div>
              <div className="acct-kv-value">
                {editingDetails ? (
                  <div style={{ display: "grid", gap: 8 }}>
                    <div className="acct-seg-group" role="radiogroup" aria-label="Account Type">
                      <button
                        type="button"
                        role="radio"
                        aria-checked={values.account_type === "individual"}
                        disabled={downgradeLocked}
                        title={
                          downgradeLocked
                            ? "Remove team members before downgrading to Individual"
                            : undefined
                        }
                        className={`acct-seg-btn ${values.account_type === "individual" ? "is-active" : ""}`}
                        onClick={() =>
                          setValues((p) => ({ ...p, account_type: "individual" }))
                        }
                      >
                        Individual
                      </button>
                      <button
                        type="button"
                        role="radio"
                        aria-checked={values.account_type === "organization"}
                        className={`acct-seg-btn ${values.account_type === "organization" ? "is-active" : ""}`}
                        onClick={() =>
                          setValues((p) => ({ ...p, account_type: "organization" }))
                        }
                      >
                        Organization
                      </button>
                    </div>
                    {initial.account_type === "individual" &&
                      values.account_type === "organization" && (
                        <div
                          style={{
                            padding: "8px 12px",
                            borderRadius: 6,
                            background: "rgba(229, 169, 92, 0.10)",
                            border: "1px solid rgba(229, 169, 92, 0.28)",
                            fontSize: 12.5,
                            color: "var(--ink-primary)",
                          }}
                        >
                          Upgrading to Organization keeps your tenant ID, encrypted BYOK keys, ORBIT API keys, and prepaid credits 100% intact.
                        </div>
                      )}
                    {downgradeLocked && (
                      <div style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12, color: "var(--ink-muted)" }}>
                        <Lock size={12} aria-hidden="true" />
                        <span>Organization has {memberCount} members; remove teammates before switching to Individual.</span>
                      </div>
                    )}
                  </div>
                ) : (
                  <div className="acct-seg-group" aria-label="Current Account Type">
                    <span className={`acct-seg-btn ${values.account_type === "individual" ? "is-active" : ""}`} style={{ cursor: "default" }}>
                      Individual
                    </span>
                    <span className={`acct-seg-btn ${values.account_type === "organization" ? "is-active" : ""}`} style={{ cursor: "default" }}>
                      Organization
                    </span>
                  </div>
                )}
              </div>
            </div>

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-fullname">
                FULL NAME {editingDetails && <span style={{ color: "var(--status-danger)" }}>*</span>}
              </label>
              <div className="acct-kv-value">
                {editingDetails ? (
                  <>
                    <input
                      id="prof-fullname"
                      name="full_name"
                      autoComplete="name"
                      className="acct-input"
                      type="text"
                      aria-required="true"
                      aria-invalid={Boolean(detailsErrors.full_name)}
                      aria-describedby={detailsErrors.full_name ? "prof-fullname-err" : undefined}
                      value={values.full_name}
                      onChange={(e) => setValues((p) => ({ ...p, full_name: e.target.value }))}
                      onBlur={() =>
                        setDetailsErrors((e) => ({
                          ...e,
                          full_name: validateProfileField("full_name", values) ?? undefined,
                        }))
                      }
                    />
                    {detailsErrors.full_name && (
                      <p id="prof-fullname-err" className="acct-field-error">
                        {detailsErrors.full_name}
                      </p>
                    )}
                  </>
                ) : (
                  <span>{values.full_name || "—"}</span>
                )}
              </div>
            </div>

            <div className="acct-kv-row">
              <div className="acct-kv-label">EMAIL</div>
              <div className="acct-kv-value">
                <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                  <span>{initial.email}</span>
                  <span className="badge" style={{ cursor: "default" }}>
                    {initial.auth_provider || "Neon Auth"} · Verified
                  </span>
                </div>
              </div>
            </div>

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-wsname">
                WORKSPACE {editingDetails && <span style={{ color: "var(--status-danger)" }}>*</span>}
              </label>
              <div className="acct-kv-value">
                {editingDetails ? (
                  <>
                    <input
                      id="prof-wsname"
                      name="workspace_name"
                      className="acct-input"
                      type="text"
                      aria-required="true"
                      aria-invalid={Boolean(detailsErrors.workspace_name)}
                      aria-describedby={detailsErrors.workspace_name ? "prof-wsname-err" : undefined}
                      value={values.workspace_name}
                      onChange={(e) => setValues((p) => ({ ...p, workspace_name: e.target.value }))}
                      onBlur={() =>
                        setDetailsErrors((e) => ({
                          ...e,
                          workspace_name: validateProfileField("workspace_name", values) ?? undefined,
                        }))
                      }
                    />
                    {detailsErrors.workspace_name && (
                      <p id="prof-wsname-err" className="acct-field-error">
                        {detailsErrors.workspace_name}
                      </p>
                    )}
                  </>
                ) : (
                  <span>{values.workspace_name || "—"}</span>
                )}
              </div>
            </div>

            {(values.account_type === "organization" || editingDetails) &&
              values.account_type === "organization" && (
                <>
                  <div className="acct-kv-row">
                    <label className="acct-kv-label" htmlFor="prof-org">
                      ORGANIZATION {editingDetails && <span style={{ color: "var(--status-danger)" }}>*</span>}
                    </label>
                    <div className="acct-kv-value">
                      {editingDetails ? (
                        <>
                          <input
                            id="prof-org"
                            name="organization_name"
                            autoComplete="organization"
                            className="acct-input"
                            type="text"
                            aria-required="true"
                            aria-invalid={Boolean(detailsErrors.organization_name)}
                            aria-describedby={detailsErrors.organization_name ? "prof-org-err" : undefined}
                            value={values.organization_name}
                            onChange={(e) =>
                              setValues((p) => ({ ...p, organization_name: e.target.value }))
                            }
                            onBlur={() =>
                              setDetailsErrors((e) => ({
                                ...e,
                                organization_name:
                                  validateProfileField("organization_name", values) ?? undefined,
                              }))
                            }
                          />
                          {detailsErrors.organization_name && (
                            <p id="prof-org-err" className="acct-field-error">
                              {detailsErrors.organization_name}
                            </p>
                          )}
                        </>
                      ) : (
                        <span>{values.organization_name || "—"}</span>
                      )}
                    </div>
                  </div>

                  <div className="acct-kv-row">
                    <label className="acct-kv-label" htmlFor="prof-role">
                      ROLE &amp; TEAM {editingDetails && <span style={{ color: "var(--status-danger)" }}>*</span>}
                    </label>
                    <div className="acct-kv-value">
                      {editingDetails ? (
                        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
                          <select
                            id="prof-role"
                            name="role_title"
                            className="acct-input"
                            value={values.role_title}
                            onChange={(e) => setValues((p) => ({ ...p, role_title: e.target.value }))}
                          >
                            {ORG_ROLES.map((r) => (
                              <option key={r.value} value={r.value}>
                                {r.label}
                              </option>
                            ))}
                          </select>
                          <select
                            id="prof-team"
                            aria-label="Team Size"
                            name="team_size"
                            className="acct-input"
                            value={values.team_size}
                            onChange={(e) => setValues((p) => ({ ...p, team_size: e.target.value }))}
                          >
                            {TEAM_SIZES.map((s) => (
                              <option key={s} value={s}>
                                {s} engineers
                              </option>
                            ))}
                          </select>
                        </div>
                      ) : (
                        <span>
                          {roleLabel} · {values.team_size}
                        </span>
                      )}
                    </div>
                  </div>
                </>
              )}

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-slug">
                WORKSPACE SLUG
              </label>
              <div className="acct-kv-value">
                {editingDetails ? (
                  <>
                    <input
                      id="prof-slug"
                      name="workspace_slug"
                      className="acct-input mono"
                      type="text"
                      aria-invalid={Boolean(detailsErrors.workspace_slug)}
                      aria-describedby={detailsErrors.workspace_slug ? "prof-slug-err" : undefined}
                      value={values.workspace_slug}
                      onChange={(e) =>
                        setValues((p) => ({ ...p, workspace_slug: slugifyWorkspace(e.target.value) }))
                      }
                      placeholder="acme-fintech"
                    />
                    {detailsErrors.workspace_slug && (
                      <p id="prof-slug-err" className="acct-field-error">
                        {detailsErrors.workspace_slug}
                      </p>
                    )}
                  </>
                ) : (
                  <span className="mono">{values.workspace_slug || "—"}</span>
                )}
              </div>
            </div>

            {!editingDetails && (
              <div className="acct-kv-row">
                <div className="acct-kv-label">COUNTRY &amp; GSTIN</div>
                <div className="acct-kv-value">
                  <span className="mono" style={{ fontSize: 13.5 }}>
                    {values.state_code ? `${countryLabel} (${values.state_code})` : countryLabel}
                    {values.gstin ? ` · ${values.gstin}` : " · —"}
                  </span>
                </div>
              </div>
            )}
          </div>
        </form>
      </section>

      {/* Card 3 — BILLING & TAX PROFILE Card */}
      <section className="acct-card" aria-label="Billing and Tax Profile">
        <form onSubmit={handleSaveBilling} noValidate>
          <div className="acct-card-header">
            <h2 className="acct-card-title">BILLING &amp; TAX PROFILE</h2>
            {!editingBilling ? (
              <button
                type="button"
                className="acct-hairline-btn"
                onClick={() => setEditingBilling(true)}
              >
                EDIT BILLING
              </button>
            ) : (
              <div style={{ display: "flex", gap: 8 }}>
                <button type="button" className="acct-hairline-btn" onClick={cancelBilling}>
                  CANCEL
                </button>
                <button
                  type="submit"
                  className="acct-solid-btn"
                  disabled={!billingDirty || busySection === "billing"}
                >
                  {busySection === "billing" ? "SAVING..." : "SAVE BILLING"}
                </button>
              </div>
            )}
          </div>

          <div className="acct-kv-list">
            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-country">
                COUNTRY {editingBilling && <span style={{ color: "var(--status-danger)" }}>*</span>}
              </label>
              <div className="acct-kv-value">
                {editingBilling ? (
                  <select
                    id="prof-country"
                    name="country_code"
                    autoComplete="country"
                    className="acct-input"
                    value={values.country_code}
                    onChange={(e) => {
                      const code = e.target.value;
                      setValues((p) => ({
                        ...p,
                        country_code: code,
                        state_code: code === "IN" ? p.state_code : "",
                      }));
                    }}
                  >
                    {COUNTRIES.map((c) => (
                      <option key={c.code} value={c.code}>
                        {c.label}
                      </option>
                    ))}
                  </select>
                ) : (
                  <span>{countryLabel}</span>
                )}
              </div>
            </div>

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-state">
                STATE / PLACE OF SUPPLY{" "}
                {editingBilling && values.country_code === "IN" && (
                  <span style={{ color: "var(--status-danger)" }}>*</span>
                )}
              </label>
              <div className="acct-kv-value">
                {editingBilling ? (
                  <>
                    {values.country_code === "IN" ? (
                      <select
                        id="prof-state"
                        name="state_code"
                        className="acct-input"
                        aria-invalid={Boolean(billingErrors.state_code)}
                        aria-describedby={billingErrors.state_code ? "prof-state-err" : undefined}
                        value={values.state_code}
                        onChange={(e) => setValues((p) => ({ ...p, state_code: e.target.value }))}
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
                        id="prof-state"
                        name="state_code"
                        className="acct-input"
                        type="text"
                        value={values.state_code}
                        onChange={(e) => setValues((p) => ({ ...p, state_code: e.target.value }))}
                      />
                    )}
                    {billingErrors.state_code && (
                      <p id="prof-state-err" className="acct-field-error">
                        {billingErrors.state_code}
                      </p>
                    )}
                  </>
                ) : (
                  <span>{values.state_code || "—"}</span>
                )}
              </div>
            </div>

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-legal">
                LEGAL ENTITY NAME
              </label>
              <div className="acct-kv-value">
                {editingBilling ? (
                  <input
                    id="prof-legal"
                    name="legal_entity_name"
                    className="acct-input"
                    type="text"
                    value={values.legal_entity_name}
                    onChange={(e) =>
                      setValues((p) => ({ ...p, legal_entity_name: e.target.value }))
                    }
                    placeholder="Acme Systems Pvt Ltd"
                  />
                ) : (
                  <span>{values.legal_entity_name || "—"}</span>
                )}
              </div>
            </div>

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-gstin">
                GSTIN (15-CHAR)
              </label>
              <div className="acct-kv-value">
                {editingBilling ? (
                  <>
                    <input
                      id="prof-gstin"
                      name="gstin"
                      className="acct-input mono"
                      type="text"
                      maxLength={15}
                      aria-invalid={Boolean(billingErrors.gstin)}
                      aria-describedby={billingErrors.gstin ? "prof-gstin-err" : undefined}
                      value={values.gstin}
                      onChange={(e) =>
                        setValues((p) => ({ ...p, gstin: e.target.value.toUpperCase() }))
                      }
                      onBlur={() =>
                        setBillingErrors((e) => ({
                          ...e,
                          gstin: validateProfileField("gstin", values) ?? undefined,
                        }))
                      }
                      placeholder="21ABCDE1234F1Z5"
                    />
                    {billingErrors.gstin && (
                      <p id="prof-gstin-err" className="acct-field-error">
                        {billingErrors.gstin}
                      </p>
                    )}
                  </>
                ) : (
                  <span className="mono">{values.gstin || "—"}</span>
                )}
              </div>
            </div>

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-bemail">
                BILLING EMAIL
              </label>
              <div className="acct-kv-value">
                {editingBilling ? (
                  <>
                    <input
                      id="prof-bemail"
                      name="billing_email"
                      autoComplete="email"
                      className="acct-input"
                      type="email"
                      aria-invalid={Boolean(billingErrors.billing_email)}
                      value={values.billing_email}
                      onChange={(e) => setValues((p) => ({ ...p, billing_email: e.target.value }))}
                    />
                    {billingErrors.billing_email && (
                      <p className="acct-field-error">{billingErrors.billing_email}</p>
                    )}
                  </>
                ) : (
                  <span>{values.billing_email || initial.email}</span>
                )}
              </div>
            </div>

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-phone">
                PHONE (CHECKOUT PREFILL)
              </label>
              <div className="acct-kv-value">
                {editingBilling ? (
                  <input
                    id="prof-phone"
                    name="phone"
                    autoComplete="tel"
                    className="acct-input mono"
                    type="tel"
                    value={values.phone}
                    onChange={(e) => setValues((p) => ({ ...p, phone: e.target.value }))}
                    placeholder="+91 98765 43210"
                  />
                ) : (
                  <span className="mono">{values.phone || "—"}</span>
                )}
              </div>
            </div>

            <div className="acct-kv-row">
              <label className="acct-kv-label" htmlFor="prof-addr">
                BILLING ADDRESS
              </label>
              <div className="acct-kv-value">
                {editingBilling ? (
                  <input
                    id="prof-addr"
                    name="billing_address"
                    autoComplete="street-address"
                    className="acct-input"
                    type="text"
                    value={values.billing_address}
                    onChange={(e) => setValues((p) => ({ ...p, billing_address: e.target.value }))}
                    placeholder="Street, City, State, PIN"
                  />
                ) : (
                  <span>{values.billing_address || "—"}</span>
                )}
              </div>
            </div>
          </div>
        </form>
      </section>

      {/* Card 4 — GUARDRAILS & PRIVACY Card */}
      <section className="acct-card" aria-label="Guardrails and Privacy">
        <div className="acct-card-header">
          <h2 className="acct-card-title">GUARDRAILS &amp; PRIVACY</h2>
        </div>

        <div className="acct-kv-list">
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 16,
              padding: "16px 22px",
              borderBottom: "1px solid var(--border-hairline)",
              flexWrap: "wrap",
            }}
          >
            <div>
              <div style={{ fontSize: 14, fontWeight: 600, color: "var(--ink-primary)" }}>
                {shieldOn ? `${activePresetLabel} PII Shield` : "India DPDP PII Shield"}
              </div>
              <div style={{ fontSize: 13, color: "var(--ink-muted)", marginTop: 2 }}>
                Automatically mask sensitive identifiers in prompts and streams.
              </div>
            </div>

            <button
              type="button"
              role="switch"
              aria-checked={shieldOn}
              aria-label="Toggle PII Shield"
              disabled={busySection === "shield"}
              onClick={() => void handleToggleShield()}
              style={{
                position: "relative",
                width: 44,
                height: 24,
                borderRadius: 999,
                border: shieldOn
                  ? "1px solid var(--ink-primary)"
                  : "1px solid var(--border-strong)",
                background: shieldOn ? "var(--btn-primary-bg)" : "var(--bg-inset)",
                cursor: busySection === "shield" ? "wait" : "pointer",
                padding: 0,
                flexShrink: 0,
                transition: "background-color 160ms ease, border-color 160ms ease",
              }}
            >
              <span
                aria-hidden="true"
                style={{
                  position: "absolute",
                  top: 3,
                  left: shieldOn ? 23 : 3,
                  width: 16,
                  height: 16,
                  borderRadius: "50%",
                  background: shieldOn ? "var(--btn-primary-ink)" : "var(--ink-muted)",
                  transition: "left 160ms ease",
                }}
              />
            </button>
          </div>

          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 12,
              padding: "14px 22px",
              flexWrap: "wrap",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12.5, color: "var(--ink-muted)" }}>
              <ShieldCheck size={15} color="var(--accent-brand)" aria-hidden="true" />
              <span className="mono">
                CONSENT RECORD · {initial.consent_version || "v2026-12-v1"}
                {initial.consented_at ? ` · Recorded ${initial.consented_at.slice(0, 10)}` : ""}
              </span>
            </div>

            {onOpenPrivacy && (
              <button
                type="button"
                className="acct-hairline-btn"
                onClick={onOpenPrivacy}
              >
                Export My Data / Privacy &amp; DPDP
              </button>
            )}
          </div>
        </div>
      </section>
    </div>
  );
}
