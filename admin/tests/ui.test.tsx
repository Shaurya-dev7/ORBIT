import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi, afterEach } from "vitest";
import App from "../src/App";
import { ConfirmActionModal } from "../src/components/ConfirmActionModal";
import { AdminApiClient } from "../src/lib/api";
import {
  buildInvoicesCsv,
  csvCell,
  EULA_ACCEPTANCE_PAYLOAD,
  isCardFullyQuarantined,
  isLoopbackHostname,
  parseStrictNumber,
} from "../src/lib/format";
import { FleetProvidersView } from "../src/views/FleetProvidersView";
import { OverviewView } from "../src/views/OverviewView";

describe("Admin Pre-Release Pass 2 UI & Helpers", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("1. parseStrictNumber rejects empty strings, NaN, out-of-range, and non-integers", () => {
    expect(parseStrictNumber("", { min: 0 }).ok).toBe(false);
    expect(parseStrictNumber("   ", { min: 0 }).ok).toBe(false);
    expect(parseStrictNumber("abc", { min: 0 }).ok).toBe(false);
    expect(parseStrictNumber("Infinity", { min: 0 }).ok).toBe(false);
    expect(parseStrictNumber("-1", { min: 0 }).ok).toBe(false);
    expect(parseStrictNumber("1.5", { min: 1, integer: true }).ok).toBe(false);

    const ok = parseStrictNumber("42", { min: 1, integer: true });
    expect(ok).toEqual({ ok: true, value: 42 });
  });

  it("2. isLoopbackHostname strictly permits loopback origins only", () => {
    expect(isLoopbackHostname("localhost")).toBe(true);
    expect(isLoopbackHostname("127.0.0.1")).toBe(true);
    expect(isLoopbackHostname("[::1]")).toBe(true);
    expect(isLoopbackHostname("admin.orbitkernel.dev")).toBe(false);
    expect(isLoopbackHostname("localhost.evil.com")).toBe(false);
  });

  it("3. buildInvoicesCsv produces RFC-4180 formula-injection-safe CSV", () => {
    expect(csvCell("=CMD|' /C calc'!A0")).toBe("'=CMD|' /C calc'!A0");
    expect(csvCell("+123")).toBe("'+123");
    expect(csvCell('hello, "world"')).toBe('"hello, ""world"""');

    const csv = buildInvoicesCsv([
      {
        invoice_id: "inv-1",
        invoice_number: "ORB/26-27/0001",
        fy_code: "26-27",
        sequence_no: 1,
        tenant_id: "=evil_tenant",
        external_ref: "pay_1",
        provider: "razorpay",
        external_payment_id: "rzp_1",
        document_kind: "tax_invoice",
        tax_mode: "cgst_sgst",
        currency: "INR",
        taxable_minor_units: 100000,
        cgst_minor_units: 9000,
        sgst_minor_units: 9000,
        igst_minor_units: 0,
        total_minor_units: 118000,
        credited_nano_usd: 10000000000,
        sac_code: "998315",
        reverse_charge: false,
        place_of_supply: "21-Odisha",
        issued_at: "2027-01-01T00:00:00Z",
      },
    ]);
    const lines = csv.split("\r\n");
    expect(lines).toHaveLength(2);
    expect(lines[0]).toContain("invoice_number,fy_code,tenant_id");
    expect(lines[1]).toContain("ORB/26-27/0001");
    expect(lines[1]).toContain("'=evil_tenant");
    expect(lines[1]).toContain("1180.00");
  });

  it("4. AdminApiClient attaches X-Orbit-Break-Glass-Readonly: 1 and performs 1-shot 401 refresh retry", async () => {
    const seenAuth: string[] = [];
    const seenBg: string[] = [];
    let calls = 0;

    vi.stubGlobal(
      "fetch",
      vi.fn(async (_url: RequestInfo | URL, init?: RequestInit) => {
        calls += 1;
        const h = new Headers(init?.headers);
        seenAuth.push(h.get("authorization") ?? "");
        seenBg.push(h.get("x-orbit-break-glass-readonly") ?? "");
        if (calls === 1) {
          return new Response(JSON.stringify({ code: "UNAUTHORIZED", message: "expired" }), {
            status: 401,
            headers: { "content-type": "application/json" },
          });
        }
        return new Response(JSON.stringify({ ok: true }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }),
    );

    const refresher = vi.fn(async () => "fresh-jwt-token");
    const client = new AdminApiClient({
      jwtToken: "expired-jwt",
      breakGlassReadonly: true,
      onUnauthorizedRefresh: refresher,
    });

    const out = await client.get<{ ok: boolean }>("/api/admin/overview");
    expect(out.ok).toBe(true);
    expect(refresher).toHaveBeenCalledTimes(1);
    expect(seenAuth).toEqual(["Bearer expired-jwt", "Bearer fresh-jwt-token"]);
    expect(seenBg).toEqual(["1", "1"]);
  });

  it("5. ConfirmActionModal renders audit reason and high-risk confirmPhrase requirements", () => {
    const html = renderToStaticMarkup(
      React.createElement(ConfirmActionModal, {
        action: {
          title: "Force-Quarantine Worker Card repo-fixer",
          description: "Quarantines all trust tiers.",
          danger: true,
          confirmPhrase: "repo-fixer",
          submitLabel: "Force-Quarantine",
          onConfirm: async () => undefined,
        },
        onClose: () => undefined,
      }),
    );
    expect(html).toContain("Force-Quarantine Worker Card repo-fixer");
    expect(html).toContain("3–500 chars");
    expect(html).toContain("repo-fixer");
    expect(html).toContain("disabled");
  });

  it("6. OverviewView and FleetProvidersView expose F1/F2 signer vitals, conflicted/quarantined filters, and Worker Cards controls", () => {
    const client = new AdminApiClient({ jwtToken: "test" });
    const overviewHtml = renderToStaticMarkup(
      React.createElement(OverviewView, {
        api: client,
        onConfirm: () => undefined,
        onKillSwitchesChanged: () => undefined,
      }),
    );
    expect(overviewHtml).toContain("Receipt Signer (orbit-signer)");
    expect(overviewHtml).toContain("quarantined tasks");
    expect(overviewHtml).toContain("conflicted tasks");
    expect(overviewHtml).toContain("scheduled cards");

    const fleetHtml = renderToStaticMarkup(
      React.createElement(FleetProvidersView, {
        api: client,
        onConfirm: () => undefined,
      }),
    );
    expect(fleetHtml).toContain('value="conflicted"');
    expect(fleetHtml).toContain('value="quarantined"');
    expect(fleetHtml).toContain("Scheduled &amp; Active Worker Cards");
    expect(fleetHtml).toContain('aria-label="Filter worker cards by trust tier"');
  });

  it("7. App renders Email + Google + GitHub sign-in and hides Local Loopback Dev Sign-In on non-loopback hostnames", () => {
    vi.stubGlobal("window", {
      location: { hostname: "admin.orbitkernel.dev", href: "https://admin.orbitkernel.dev/" },
    });
    const html = renderToStaticMarkup(React.createElement(App));
    expect(html).toContain("ORBIT Mission Control");
    expect(html).toContain("Sign In with Email");
    expect(html).toContain("Continue with Google");
    expect(html).toContain("Continue with GitHub");
    expect(html).not.toContain("Local Loopback Dev Sign-In");
  });

  it("8. CodeRabbit #6 & #7 helpers: eula_accepted boolean & partial-quarantine check", () => {
    expect(EULA_ACCEPTANCE_PAYLOAD).toEqual({ eula_accepted: true });
    expect("eula_accepted_at" in EULA_ACCEPTANCE_PAYLOAD).toBe(false);

    // Partial quarantine (one quarantined, one still scheduled) MUST stay enabled
    expect(
      isCardFullyQuarantined({
        reversible_narrow: "quarantined",
        irreversible_narrow: "scheduled",
      }),
    ).toBe(false);
    expect(isCardFullyQuarantined({})).toBe(false);
    expect(
      isCardFullyQuarantined({
        reversible_narrow: "quarantined",
        irreversible_narrow: "quarantined",
      }),
    ).toBe(true);
  });
});
