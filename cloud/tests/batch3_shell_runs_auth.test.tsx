import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AccountLayout } from "../src/components/AccountLayout";
import { LiveRunsView, formatDurationMs, type WorkflowItem } from "../src/components/LiveRunsView";
import { OrbitAuthPage } from "../src/components/OrbitAuthPage";
import { OrbitB2BFooter } from "../src/components/OrbitB2BFooter";

const MOCK_WORKFLOWS: WorkflowItem[] = [
  {
    workflow_id: "31c0309d-aaaa-bbbb-cccc-123456962a9d",
    status: "failed",
    total_tasks: 1,
    completed_tasks: 0,
    running_tasks: 0,
    paused_tasks: 0,
    failed_tasks: 1,
    progress_pct: 100, // legacy backend field — UI must NOT display 100% for failed 0/1
    started_at: "2026-12-28T00:00:00Z",
    elapsed_ms: 61_172_000,
    active_agents: [],
  },
  {
    workflow_id: "7b8f9100-1111-2222-3333-444455556666",
    status: "completed",
    total_tasks: 2,
    completed_tasks: 2,
    running_tasks: 0,
    paused_tasks: 0,
    failed_tasks: 0,
    progress_pct: 100,
    started_at: "2026-12-28T10:00:00Z",
    elapsed_ms: 53_800,
    active_agents: [],
  },
];

describe("Batch 3: Top-bar nav, Live runs, Auth 3D sphere & B2B footer", () => {
  it("renders centered top-bar navigation links and B2B footer inside AccountLayout", () => {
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
        <div>Dashboard body</div>
      </AccountLayout>,
    );

    expect(html).toContain("acct-topbar-nav");
    expect(html).toContain("acct-top-links");
    expect(html).toContain(">Platform</a>");
    expect(html).toContain(">Docs</a>");
    expect(html).toContain(">Pricing</a>");
    expect(html).toContain(">Use Cases</a>");
    expect(html).toContain(">Resources</a>");
    expect(html).toContain("orbit-b2b-footer");
    expect(html).toContain("ORBIT Systems");
    expect(html).toContain("site-footer-watermark");
  });

  it("formats elapsed durations into human-readable units", () => {
    expect(formatDurationMs(300)).toBe("300ms");
    expect(formatDurationMs(53_800)).toBe("53.8s");
    expect(formatDurationMs(252_000)).toBe("4m 12s");
    expect(formatDurationMs(61_172_000)).toBe("16h 59m");
  });

  it("renders LiveRunsView without 100% on failed 0/1, with semantic pills, filter counts, and ActionMenu", () => {
    const html = renderToStaticMarkup(
      <LiveRunsView
        workflows={MOCK_WORKFLOWS}
        loading={false}
        error={null}
        streamStatus="connected"
        onRefresh={vi.fn()}
        onLoadEvents={vi.fn(async () => [])}
        onSteerTask={vi.fn(async () => {})}
        onReplayExecution={vi.fn(async () => {})}
        onCancelTask={vi.fn(async () => {})}
        onOpenConnect={vi.fn()}
      />,
    );

    expect(html).toContain(">Live runs</h1>");
    expect(html).toContain("0/1 · 1 failed");
    expect(html).not.toContain("100% (0/1)");
    expect(html).toContain("16h 59m");
    expect(html).toContain("53.8s");
    expect(html).toContain("31c0309d…962a9d");
    expect(html).toContain("live-status-pill is-failed");
    expect(html).toContain("live-status-pill is-completed");
    expect(html).toContain("Actions for 31c0309d-aaaa-bbbb-cccc-123456962a9d");
    expect(html).toContain("All</span> <span");
  });

  it("renders OrbitAuthPage with orbital visual, mode switcher, OAuth/email controls, and B2B footer", () => {
    const html = renderToStaticMarkup(
      <OrbitAuthPage
        siteBaseUrl="https://orbitkernel.dev"
        signupConsent={true}
        onConsentChange={vi.fn()}
        onAuthenticated={vi.fn()}
        onDevSignIn={vi.fn()}
      />,
    );

    expect(html).toContain("oap-orbit-system");
    expect(html).toContain("Sign in to ORBIT");
    expect(html).toContain("Create account");
    expect(html).toContain("Google");
    expect(html).toContain("GitHub");
    expect(html).toContain("Continue with email");
    expect(html).toContain("orbit-b2b-footer");
    expect(html).not.toContain("oap-sphere-stage");
  });

  it("renders exact B2B footer columns and copyright notice", () => {
    const html = renderToStaticMarkup(<OrbitB2BFooter siteBaseUrl="https://orbitkernel.dev" />);
    expect(html).toContain("PRODUCT");
    expect(html).toContain("RESOURCES");
    expect(html).toContain("LEGAL");
    expect(html).toContain("Zero-trust userspace Rust execution kernel for autonomous AI agents.");
    expect(html).toContain("ORBIT Systems. All rights reserved.");
  });
});
