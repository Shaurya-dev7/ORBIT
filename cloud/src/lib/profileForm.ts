import {
  COMPLIANCE_PRESETS,
  COUNTRIES,
  INDIAN_STATES,
  ORG_ROLES,
  PERSONAL_EMAIL_DOMAINS,
  TEAM_SIZES,
  slugifyWorkspace,
} from "./profileConstants";

export {
  COMPLIANCE_PRESETS,
  COUNTRIES,
  INDIAN_STATES,
  ORG_ROLES,
  PERSONAL_EMAIL_DOMAINS,
  TEAM_SIZES,
  slugifyWorkspace,
};

export type AccountType = "individual" | "organization";
export type CompliancePreset = "standard" | "dpdp" | "gdpr" | "hipaa" | "ccpa";

export interface NotificationPreferences {
  low_balance_alerts: boolean;
  billing_receipts: boolean;
  security_key_alerts: boolean;
  weekly_usage_digest: boolean;
}

export interface ProfileFormValues {
  account_type: AccountType;
  full_name: string;
  workspace_name: string;
  workspace_slug: string;
  organization_name: string;
  role_title: string;
  team_size: string;
  country_code: string;
  state_code: string;
  billing_email: string;
  legal_entity_name: string;
  gstin: string;
  phone: string;
  billing_address: string;
  compliance_preset: CompliancePreset;
  consent_accepted: boolean;
}

export type ProfileFieldErrors = Partial<Record<keyof ProfileFormValues, string>>;

/** Active 2026 Indian 15-char GSTIN format (rejects discontinued state codes 00, 25, 28). */
export const ACTIVE_GSTIN_REGEX =
  /^(0[1-9]|1[0-9]|2[0-4]|2[6-7]|2[9]|3[0-8]|97|99)[A-Z]{5}[0-9]{4}[A-Z][1-9A-Z]Z[0-9A-Z]$/;

const SLUG_REGEX = /^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$/;
const EMAIL_REGEX = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

export function validateGstinStrict(raw: string): string | null {
  const clean = raw.trim().toUpperCase();
  if (!clean) return null;
  if (!ACTIVE_GSTIN_REGEX.test(clean)) {
    return "Enter a valid 15-character Indian GSTIN (e.g. 21ABCDE1234F1Z5)";
  }
  return null;
}

export function validateProfileField(
  field: keyof ProfileFormValues,
  values: ProfileFormValues,
  options: { requireConsent?: boolean } = {},
): string | null {
  switch (field) {
    case "full_name": {
      const v = values.full_name.trim();
      if (v.length < 2 || v.length > 120) {
        return "Full Name must be 2 to 120 characters.";
      }
      return null;
    }
    case "workspace_name": {
      const v = values.workspace_name.trim();
      if (v.length < 2 || v.length > 120) {
        return "Workspace Name must be 2 to 120 characters.";
      }
      return null;
    }
    case "workspace_slug": {
      const v = values.workspace_slug.trim().toLowerCase();
      if (!v) return null;
      if (v.length < 2 || v.length > 64 || !SLUG_REGEX.test(v)) {
        return "Slug must be 2–64 lowercase letters, numbers, or hyphens (no leading/trailing hyphen).";
      }
      return null;
    }
    case "organization_name": {
      if (values.account_type !== "organization") return null;
      const v = values.organization_name.trim();
      if (v.length < 2 || v.length > 120) {
        return "Organization Name is required (2 to 120 characters).";
      }
      return null;
    }
    case "role_title": {
      if (values.account_type !== "organization") return null;
      if (!values.role_title.trim()) return "Please select your role.";
      return null;
    }
    case "team_size": {
      if (values.account_type !== "organization") return null;
      if (!values.team_size.trim()) return "Please select your team size.";
      return null;
    }
    case "country_code": {
      const v = values.country_code.trim().toUpperCase();
      if (v.length < 2 || v.length > 5) return "Please select a country.";
      return null;
    }
    case "state_code": {
      if (values.country_code === "IN" && !values.state_code.trim()) {
        return "State / Union Territory is required for India (GST Place of Supply).";
      }
      return null;
    }
    case "billing_email": {
      const v = values.billing_email.trim();
      if (!v) return null;
      if (!EMAIL_REGEX.test(v)) return "Enter a valid billing email address.";
      return null;
    }
    case "legal_entity_name": {
      if (values.legal_entity_name.trim().length > 160) {
        return "Legal Entity Name must be 160 characters or fewer.";
      }
      return null;
    }
    case "gstin":
      return validateGstinStrict(values.gstin);
    case "phone": {
      if (values.phone.trim().length > 24) {
        return "Phone number must be 24 characters or fewer.";
      }
      return null;
    }
    case "billing_address": {
      if (values.billing_address.trim().length > 400) {
        return "Billing address must be 400 characters or fewer.";
      }
      return null;
    }
    case "consent_accepted": {
      if (options.requireConsent && !values.consent_accepted) {
        return "Please accept the DPDP Rule 3 notice & Terms of Service.";
      }
      return null;
    }
    default:
      return null;
  }
}

export function validateProfileForm(
  values: ProfileFormValues,
  options: {
    fields?: (keyof ProfileFormValues)[];
    requireConsent?: boolean;
  } = {},
): ProfileFieldErrors {
  const fieldsToCheck: (keyof ProfileFormValues)[] =
    options.fields ?? [
      "full_name",
      "workspace_name",
      "workspace_slug",
      "organization_name",
      "role_title",
      "team_size",
      "country_code",
      "state_code",
      "billing_email",
      "legal_entity_name",
      "gstin",
      "phone",
      "billing_address",
      "consent_accepted",
    ];
  const errors: ProfileFieldErrors = {};
  for (const field of fieldsToCheck) {
    const err = validateProfileField(field, values, options);
    if (err) errors[field] = err;
  }
  return errors;
}

export function buildUpsertProfilePayload(
  values: ProfileFormValues,
  actorEmail: string,
  options: { includeConsent?: boolean; applyCompliancePreset?: boolean } = {},
): Record<string, unknown> {
  const isOrg = values.account_type === "organization";
  const cleanSlug = values.workspace_slug.trim().toLowerCase();
  const cleanGstin = values.gstin.trim().toUpperCase();
  const payload: Record<string, unknown> = {
    account_type: values.account_type,
    display_name: values.full_name.trim(),
    workspace_name: values.workspace_name.trim(),
    workspace_slug: cleanSlug || undefined,
    organization_name: isOrg ? values.organization_name.trim() : undefined,
    role_title: isOrg ? values.role_title.trim() : undefined,
    team_size: isOrg ? values.team_size.trim() : undefined,
    compliance_preset: values.compliance_preset,
    apply_compliance_preset:
      options.applyCompliancePreset ?? values.compliance_preset !== "standard",
    onboarding_completed: true,
    actor_email: actorEmail,
    billing: {
      country_code: values.country_code.trim().toUpperCase(),
      state_code: values.state_code.trim() || undefined,
      billing_email: values.billing_email.trim() || actorEmail,
      legal_entity_name: values.legal_entity_name.trim() || undefined,
      gstin: cleanGstin || undefined,
      phone: values.phone.trim() || undefined,
      billing_address: values.billing_address.trim() || undefined,
    },
  };
  if (options.includeConsent) {
    payload.consent_accepted = values.consent_accepted;
    payload.consent_version = "2026-12-v1";
    payload.notice_purposes = [
      "account_authentication",
      "agent_execution_telemetry",
      "billing_and_security_audit",
    ];
  }
  return payload;
}

export function isPersonalEmailDomain(email: string): boolean {
  const domain = (email.split("@")[1] ?? "").toLowerCase();
  return PERSONAL_EMAIL_DOMAINS.includes(domain);
}
