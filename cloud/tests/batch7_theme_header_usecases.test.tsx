import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AccountLayout } from "../src/components/AccountLayout";
import { OrbitCloudDocs } from "../src/components/OrbitCloudDocs";
import { ThemeToggle } from "../src/components/ThemeToggle";
import { UseCasesView } from "../src/components/UseCasesView";
import { applyOrbitTheme } from "../src/lib/useTheme";

describe("Batch 7: Dark/Light theme, unified header, Use Cases & Docs SVG icons", () => {
  it("renders ThemeToggle as an accessible 2-state switch with aria-label and aria-checked", () => {
    const html = renderToStaticMarkup(<ThemeToggle />);
    expect(html).toContain("orbit-theme-toggle");
    expect(html).toContain('role="switch"');
    expect(html).toContain('aria-checked="false"');
    expect(html).toContain('aria-label="Switch to light mode"');
    expect(html).toContain("orbit-theme-thumb");
    expect(typeof applyOrbitTheme).toBe("function");
  });

  it("renders unified Platform · Docs · Pricing · Use Cases · Resources header with native /app/docs and /app/use-cases links in AccountLayout", () => {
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
        <div>Body</div>
      </AccountLayout>,
    );

    expect(html).toContain('href="/app/docs"');
    expect(html).toContain('href="/app/use-cases"');
    expect(html).toContain("orbit-theme-toggle");
  });

  it("renders UseCasesView natively with 4 editorial use cases, filter tabs, and zero arrows", () => {
    const html = renderToStaticMarkup(
      <UseCasesView
        siteBaseUrl="https://orbitkernel.dev"
        isAuthenticated={true}
        onGoHome={vi.fn()}
        onOpenDocs={vi.fn()}
        onOpenDashboard={vi.fn()}
      />,
    );

    expect(html).toContain("Financial, billing &amp; checkout agents");
    expect(html).toContain("Regulated support &amp; healthcare agents");
    expect(html).toContain("Multi-agent research &amp; coding swarms");
    expect(html).toContain("Enterprise tool &amp; MCP governance");
    expect(html).toContain('role="tab"');
    expect(html).toContain('aria-current="page"');
    expect(html).toContain("Open Dashboard");
    expect(html.split("<footer")[0]).not.toContain("/benchmarks/");
    expect(html).not.toContain("→");
  });

  it("renders OrbitCloudDocs with unified header, real SVG TechIcons, theme toggle, and dynamic error count", () => {
    const html = renderToStaticMarkup(
      <OrbitCloudDocs
        siteBaseUrl="https://orbitkernel.dev"
        onBackHome={vi.fn()}
        onOpenAuth={vi.fn()}
      />,
    );

    expect(html).toContain("cloud-top-header");
    expect(html).toContain("orbit-theme-toggle");
    expect(html).toContain("Python");
    expect(html).toContain("TypeScript");
    expect(html).toContain("Rust");
    expect(html).toContain("MCP");
    expect(html).toContain("LangGraph");
    expect(html).toContain("error references");
    expect(html).toContain('href="/app/use-cases"');
  });
});
