import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { GuardrailsView } from "../src/components/GuardrailsView";
import { LiveRunsView, type WorkflowItem } from "../src/components/LiveRunsView";
import { PlanInvoicesView } from "../src/components/PlanInvoicesView";
import { createCloudApi } from "../src/lib/cloudApi";

describe("Batch 6: API Contract Fixes, GuardrailsView & PlanInvoicesView", () => {
  it("sends required mode for replay and reason for cancel, and surfaces real server error messages", async () => {
    const calls: Array<{ url: string; body: unknown }> = [];
    const fetchImpl = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      calls.push({ url: String(input), body: init?.body ? JSON.parse(String(init.body)) : null });
      return new Response(
        JSON.stringify({ code: "INVALID_TRANSITION", message: "Task is already completed" }),
        { status: 422, headers: { "content-type": "application/json" } },
      );
    }) as unknown as typeof fetch;

    const api = createCloudApi({
      getJwt: () => "test-jwt",
      setJwt: vi.fn(),
      fetchImpl,
    });

    await expect(api.replayExecution("task-123")).rejects.toThrow(/Task is already completed/);
    await expect(api.cancelTask("task-123")).rejects.toThrow(/INVALID_TRANSITION/);

    expect(calls[0].body).toEqual({ mode: "recorded_replay" });
    expect(calls[1].body).toEqual({
      reason: "Cancelled by operator from ORBIT Cloud",
      force: false,
    });
  });

  it("paginates LiveRunsView at 10 rows per page", () => {
    const workflows: WorkflowItem[] = Array.from({ length: 12 }, (_, i) => ({
      workflow_id: `wf-${i}-1111-2222-3333-444455556666`,
      status: i === 0 ? "completed" : "failed",
      total_tasks: 1,
      completed_tasks: i === 0 ? 1 : 0,
      running_tasks: 0,
      paused_tasks: 0,
      failed_tasks: i === 0 ? 0 : 1,
      progress_pct: 100,
      started_at: "2026-12-28T00:00:00Z",
      elapsed_ms: 1500,
      active_agents: [],
    }));

    const html = renderToStaticMarkup(
      <LiveRunsView
        workflows={workflows}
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

    expect(html).toContain("Showing 1–10 of 12");
    expect(html).toContain("1 / 2");
    expect(html).not.toContain("Abort");
  });

  it("renders GuardrailsView with aria-checked compliance cards and Mask/Block toggle", () => {
    const html = renderToStaticMarkup(
      <GuardrailsView
        initialPreset="hipaa"
        initialMode="mask"
        initialDailyCapUsd="25"
        initialLoopHealing={true}
        busy={false}
        onSave={vi.fn()}
        onOpenProjects={vi.fn()}
      />,
    );

    expect(html).toContain(">Guardrails</h1>");
    expect(html).toContain("Active: US HIPAA · Mask");
    expect(html).toContain('role="radio"');
    expect(html).toContain('aria-checked="true"');
    expect(html).toContain("India DPDP");
    expect(html).toContain("EU GDPR");
    expect(html).toContain("US HIPAA");
    expect(html).toContain("Strict All");
    expect(html).toContain("Mask sensitive data (Recommended)");
    expect(html).toContain("Block request");
  });

  it("renders PlanInvoicesView with 5-row structured rate card and empty state", () => {
    const html = renderToStaticMarkup(
      <PlanInvoicesView
        balanceNanoUsd={99_000_000_000}
        countryCode="IN"
        stateCode=""
        gstin=""
        billingEmail="founder@orbit.dev"
        invoices={[]}
        formatMinorUnits={(m, c) => `${c} ${m}`}
        onAddCredits={vi.fn()}
        onEditTaxDetails={vi.fn()}
        onPreviewSample={vi.fn()}
        onSelectInvoice={vi.fn()}
      />,
    );

    expect(html).toContain(">Plan &amp; invoices</h1>");
    expect(html).toContain("Pay-As-You-Go");
    expect(html).toContain("Gateway call");
    expect(html).toContain("Durable step");
    expect(html).toContain("Security / PII check");
    expect(html).toContain("Sandbox execution");
    expect(html).toContain("Artifact / DB storage");
    expect(html).toContain("Preview sample invoice");
    expect(html).toContain("CGST Rule 46");
  });
});
