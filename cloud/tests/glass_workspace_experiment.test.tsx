import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AccountLayout } from "../src/components/AccountLayout";

describe("Glass workspace experiment (feat/glass-workspace-experiment)", () => {
  it("renders floating frosted AccountLayout with 3 restrained atmospheric orbs and grain", () => {
    const html = renderToStaticMarkup(
      <AccountLayout
        activeNav="dashboard"
        onSelectNav={vi.fn()}
        onGoHome={vi.fn()}
        onSignOut={vi.fn()}
        fullName="Shaurya"
        email="shaurya@example.com"
        accountType="individual"
        workspaceName="Shaurya's Workspace"
        tenantId="u_test"
        memberCount={1}
        workspaces={[{ tenant_id: "u_test", role: "owner", is_personal: true }]}
        activeWorkspaceId="u_test"
        onSwitchWorkspace={vi.fn()}
      >
        <div className="card">Glass KPI</div>
      </AccountLayout>,
    );

    expect(html).toContain("orbit-glass-shell");
    expect(html).toContain("orbit-glass-backdrop");
    expect(html).toContain("orbit-glass-orb--emerald");
    expect(html).toContain("orbit-glass-orb--bronze");
    expect(html).toContain("orbit-glass-orb--crimson");
    expect(html).toContain("orbit-glass-grain");
    expect(html).toContain('data-sidebar-collapsed="false"');
    expect(html).toContain('aria-label="Collapse sidebar"');
    expect(html).toContain("acct-collapse-btn");
    expect(html).toContain("acct-nav-label");
    expect(html).not.toContain("&larr;");
    expect(html).toContain('href="/app/docs"');
    expect(html).toContain('href="/app/use-cases"');
    expect(html).toContain("orbit-theme-toggle");
  });

  it("loads Geist, Playfair Display, and JetBrains Mono in cloud/index.html", async () => {
    const htmlMod = await import("../index.html?raw");
    const indexHtml = htmlMod.default;
    expect(indexHtml).toContain("Geist");
    expect(indexHtml).toContain("Playfair+Display");
    expect(indexHtml).toContain("JetBrains+Mono");
  });
});
