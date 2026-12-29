import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AccountLayout } from "../src/components/AccountLayout";
import { OrbitCloudLanding } from "../src/components/OrbitCloudLanding";
import {
  bootstrapAuthSession,
  clearVerifierCacheForTest,
  signOutNeon,
} from "../src/lib/neonAuth";
import { validateProfileForm } from "../src/lib/profileForm";

describe("ORBIT Cloud Google OAuth & Profile Onboarding Lifecycle", () => {
  afterEach(() => {
    clearVerifierCacheForTest();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("exchanges neon_auth_session_verifier via /get-session first and falls back to /token when set-auth-jwt is omitted", async () => {
    const calls: string[] = [];
    const replaceState = vi.fn();

    vi.stubGlobal("window", {
      location: {
        href: "http://localhost:5173/auth/callback?neon_auth_session_verifier=ver_abc",
        origin: "http://localhost:5173",
        pathname: "/auth/callback",
        search: "?neon_auth_session_verifier=ver_abc",
      },
      history: { replaceState },
    });
    vi.stubGlobal("localStorage", {
      getItem: () => null,
      setItem: vi.fn(),
      removeItem: vi.fn(),
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        calls.push(url);
        if (url.includes("/get-session")) {
          return new Response(
            JSON.stringify({
              user: { id: "usr_1", email: "founder@acme.io", name: "Ada Lovelace" },
              session: { providerId: "google" },
            }),
            { status: 200 },
          );
        }
        if (url.endsWith("/token")) {
          return new Response(JSON.stringify({ token: "eyJ.eyJ.sig" }), { status: 200 });
        }
        return new Response("{}", { status: 404 });
      }),
    );

    const outcome = await bootstrapAuthSession("https://auth.example.neon.tech/neondb/auth");
    expect(outcome.status).toBe("authenticated");
    expect(outcome.result?.token).toBe("eyJ.eyJ.sig");
    expect(outcome.result?.user?.email).toBe("founder@acme.io");
    expect(calls[0]).toContain("/get-session?neon_auth_session_verifier=ver_abc");
    expect(calls[1]).toContain("/token");
    expect(replaceState).toHaveBeenCalled();
  });

  it("returns diagnostic_error when OAuth callback returns but session cookie exchange fails", async () => {
    vi.stubGlobal("window", {
      location: {
        href: "http://localhost:5173/auth/callback?neon_auth_session_verifier=ver_blocked",
        origin: "http://localhost:5173",
        pathname: "/auth/callback",
        search: "?neon_auth_session_verifier=ver_blocked",
      },
      history: { replaceState: vi.fn() },
    });
    vi.stubGlobal("localStorage", {
      getItem: () => null,
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response(JSON.stringify({}), { status: 401 })),
    );

    const outcome = await bootstrapAuthSession("https://auth.example.neon.tech/neondb/auth");
    expect(outcome.status).toBe("diagnostic_error");
    expect(outcome.diagnosticMessage).toContain("Trusted Domains");
    expect(outcome.diagnosticMessage).toContain("get-session returned HTTP 401");
  });

  it("deduplicates React StrictMode double-mount bootstrapAuthSession() calls for the same verifier", async () => {
    let getSessionCalls = 0;
    vi.stubGlobal("window", {
      location: {
        href: "http://localhost:5173/auth/callback?neon_auth_session_verifier=ver_strict_once",
        origin: "http://localhost:5173",
        pathname: "/auth/callback",
        search: "?neon_auth_session_verifier=ver_strict_once",
      },
      history: { replaceState: vi.fn() },
    });
    vi.stubGlobal("localStorage", {
      getItem: () => null,
      setItem: vi.fn(),
      removeItem: vi.fn(),
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.includes("/get-session")) {
          getSessionCalls += 1;
          return new Response(
            JSON.stringify({ user: { id: "u1", email: "strict@acme.io" } }),
            {
              status: 200,
              headers: { "set-auth-jwt": "eyJ.eyJ.strict" },
            },
          );
        }
        return new Response("{}", { status: 404 });
      }),
    );

    const [a, b] = await Promise.all([
      bootstrapAuthSession(),
      bootstrapAuthSession(),
    ]);
    expect(getSessionCalls).toBe(1);
    expect(a.status).toBe("authenticated");
    expect(b.status).toBe("authenticated");
    expect(a.result?.token).toBe("eyJ.eyJ.strict");
  });

  it("calls POST /api/neon-auth/sign-out with credentials: include during signOutNeon", async () => {
    const fetchMock = vi.fn(async () => new Response("{}", { status: 200 }));
    vi.stubGlobal("fetch", fetchMock);

    await signOutNeon("https://auth.example.neon.tech/neondb/auth");
    expect(fetchMock).toHaveBeenCalledWith(
      "https://auth.example.neon.tech/neondb/auth/sign-out",
      { method: "POST", credentials: "include" },
    );
  });

  it("validates Individual, Organization, India State, DPDP consent, and GSTIN rules", () => {
    const baseForm = {
      account_type: "individual" as const,
      full_name: "Ada Lovelace",
      workspace_name: "Ada WS",
      workspace_slug: "ada-ws",
      organization_name: "",
      role_title: "",
      team_size: "",
      legal_entity_name: "",
      billing_email: "",
      country_code: "IN",
      state_code: "29",
      billing_address: "",
      phone: "",
      gstin: "",
      compliance_preset: "dpdp" as const,
      consent_accepted: true,
    };

    const missingConsent = validateProfileForm(
      { ...baseForm, consent_accepted: false },
      { requireConsent: true },
    );
    expect(missingConsent.consent_accepted).toContain("DPDP");

    const missingOrgName = validateProfileForm(
      {
        ...baseForm,
        account_type: "organization",
        workspace_name: "Acme",
        role_title: "founder",
        team_size: "2-10",
        country_code: "US",
        state_code: "",
      },
      { requireConsent: true },
    );
    expect(missingOrgName.organization_name).toContain("Organization");

    const invalidGstin = validateProfileForm(
      { ...baseForm, gstin: "INVALID123" },
      { requireConsent: true },
    );
    expect(invalidGstin.gstin).toContain("15");

    const validOrg = validateProfileForm(
      {
        ...baseForm,
        account_type: "organization",
        workspace_name: "Acme FinTech",
        organization_name: "Acme FinTech Pvt Ltd",
        role_title: "cto",
        team_size: "11-50",
        gstin: "29ABCDE1234F1Z5",
      },
      { requireConsent: true },
    );
    expect(Object.keys(validOrg)).toHaveLength(0);
  });

  it("renders OrbitCloudLanding with Profile Icon and zero Sign-In buttons when authenticated, and Sign In when unauthenticated", () => {
    const signedInHtml = renderToStaticMarkup(
      React.createElement(OrbitCloudLanding, {
        siteBaseUrl: "",
        isAuthenticated: true,
        userFullName: "Ada Lovelace",
        userEmail: "ada@acme.io",
        onOpenAuth: vi.fn(),
        onOpenDashboard: vi.fn(),
        onOpenProfile: vi.fn(),
        onOpenDocs: vi.fn(),
      }),
    );
    expect(signedInHtml).toContain('aria-label="Open profile and workspace menu"');
    expect(signedInHtml).toContain("Dashboard");
    expect(signedInHtml).toContain("Open Dashboard");
    expect(signedInHtml).toContain("AL");
    expect(signedInHtml).not.toContain(">Sign In<");

    const signedOutHtml = renderToStaticMarkup(
      React.createElement(OrbitCloudLanding, {
        siteBaseUrl: "",
        isAuthenticated: false,
        onOpenAuth: vi.fn(),
        onOpenDocs: vi.fn(),
      }),
    );
    expect(signedOutHtml).toContain("Sign In");
    expect(signedOutHtml).toContain("Launch ORBIT Cloud");
    expect(signedOutHtml).not.toContain('aria-label="Open profile and workspace menu"');
  });

  it("renders all workspace and account routes inside unified AccountLayout left sidebar", () => {
    const layoutHtml = renderToStaticMarkup(
      React.createElement(
        AccountLayout,
        {
          activeNav: "profile",
          onSelectNav: vi.fn(),
          onGoHome: vi.fn(),
          onSignOut: vi.fn(),
          fullName: "Ada Lovelace",
          email: "ada@acme.io",
          accountType: "individual",
          workspaceName: "Ada Workspace",
          tenantId: "u_ada123",
          memberCount: 1,
          workspaces: [{ tenant_id: "u_ada123", role: "owner", is_personal: true }],
          activeWorkspaceId: "u_ada123",
          onSwitchWorkspace: vi.fn(),
          children: React.createElement("div", null, "Profile Content"),
        },
      ),
    );
    for (const label of [
      "Dashboard",
      "Console",
      "Live runs",
      "Approvals",
      "Projects",
      "API keys",
      "Provider keys",
      "MCP connect",
      "Guardrails",
      "Usage credits",
      "Plan &amp; invoices",
      "Members",
      "Profile",
      "Cloud Home",
      "Sign out",
    ]) {
      expect(layoutHtml).toContain(label);
    }
  });
});
