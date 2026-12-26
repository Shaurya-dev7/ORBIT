import { describe, expect, it } from "vitest";
import {
  buildUpsertProfilePayload,
  validateGstinStrict,
  validateProfileForm,
  type ProfileFormValues,
} from "../src/lib/profileForm";

const BASE_VALUES: ProfileFormValues = {
  account_type: "individual",
  full_name: "Shaurya Verma",
  workspace_name: "Shaurya Core",
  workspace_slug: "shaurya-core",
  organization_name: "",
  role_title: "founder",
  team_size: "2-10",
  country_code: "IN",
  state_code: "Odisha",
  billing_email: "shaurya@example.com",
  legal_entity_name: "",
  gstin: "",
  phone: "",
  billing_address: "",
  compliance_preset: "dpdp",
  consent_accepted: true,
};

describe("profileForm schema & validation", () => {
  it("accepts valid 2026 Indian GSTIN codes and rejects discontinued 25/28/00 codes", () => {
    expect(validateGstinStrict("21ABCDE1234F1Z5")).toBeNull();
    expect(validateGstinStrict("29ABCDE1234F1Z5")).toBeNull();
    expect(validateGstinStrict("25ABCDE1234F1Z5")).toContain("21ABCDE1234F1Z5");
    expect(validateGstinStrict("28ABCDE1234F1Z5")).toContain("21ABCDE1234F1Z5");
    expect(validateGstinStrict("00ABCDE1234F1Z5")).toContain("21ABCDE1234F1Z5");
  });

  it("enforces organization fields when account_type is organization", () => {
    const errs = validateProfileForm({
      ...BASE_VALUES,
      account_type: "organization",
      organization_name: "",
    });
    expect(errs.organization_name).toBeDefined();
    expect(errs.full_name).toBeUndefined();
  });

  it("requires DPDP consent on onboarding when requireConsent is true", () => {
    const errs = validateProfileForm(
      { ...BASE_VALUES, consent_accepted: false },
      { requireConsent: true },
    );
    expect(errs.consent_accepted).toBeDefined();
  });

  it("builds PUT /api/cloud/profile payload cleanly for individual and organization", () => {
    const ind = buildUpsertProfilePayload(BASE_VALUES, "shaurya@example.com", {
      includeConsent: true,
    });
    expect(ind.account_type).toBe("individual");
    expect(ind.organization_name).toBeUndefined();
    expect(ind.consent_version).toBe("2026-12-v1");

    const org = buildUpsertProfilePayload(
      {
        ...BASE_VALUES,
        account_type: "organization",
        organization_name: "Acme FinTech Pvt Ltd",
        gstin: "21abcde1234f1z5",
      },
      "shaurya@example.com",
    );
    expect(org.account_type).toBe("organization");
    expect(org.organization_name).toBe("Acme FinTech Pvt Ltd");
    expect((org.billing as { gstin?: string }).gstin).toBe("21ABCDE1234F1Z5");
  });
});
