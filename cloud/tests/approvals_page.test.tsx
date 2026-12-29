import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ApprovalsView } from "../src/components/ApprovalsView";

describe("ApprovalsView", () => {
  it("renders calm All clear empty state with zero arrows and quick action links", () => {
    const html = renderToStaticMarkup(
      <ApprovalsView
        data={{ outcome_unknown_effects: [], pending_plans: [], quarantined_tools: [] }}
        loading={false}
        error={null}
        onRefresh={vi.fn()}
        onResolveEffect={vi.fn(async () => undefined)}
        onApprovePlan={vi.fn(async () => undefined)}
        onApproveToolPin={vi.fn(async () => undefined)}
        onOpenRuns={vi.fn()}
        onOpenGuardrails={vi.fn()}
      />,
    );

    expect(html).toContain("All clear — no actions waiting for approval");
    expect(html).toContain("0 pending");
    expect(html).toContain("View live runs");
    expect(html).toContain("Review guardrails");
    expect(html).not.toContain("→");
  });

  it("renders pending OUTCOME_UNKNOWN effect, plan, and quarantined MCP tool with payload inspector and safe buttons", () => {
    const html = renderToStaticMarkup(
      <ApprovalsView
        data={{
          outcome_unknown_effects: [
            {
              effect_id: "eff_123",
              task_id: "task_abc",
              attempt_epoch: 2,
              status: "outcome_unknown",
              idempotency_key: "idem_xyz",
              updated_at: "2026-12-29T12:00:00Z",
            },
          ],
          pending_plans: [
            {
              plan_id: "plan_456",
              goal: "Deploy staging migration",
              steps: [{}, {}],
              estimated_nano_usd: 50_000_000,
            },
          ],
          quarantined_tools: [
            {
              name: "billing.charge",
              manifest_sha256: "deadbeef1234",
            },
          ],
        }}
        loading={false}
        error={null}
        onRefresh={vi.fn()}
        onResolveEffect={vi.fn(async () => undefined)}
        onApprovePlan={vi.fn(async () => undefined)}
        onApproveToolPin={vi.fn(async () => undefined)}
        onOpenRuns={vi.fn()}
        onOpenGuardrails={vi.fn()}
      />,
    );

    expect(html).toContain("3 pending");
    expect(html).toContain("OUTCOME_UNKNOWN");
    expect(html).toContain("eff_123");
    expect(html).toContain("Confirm succeeded");
    expect(html).toContain("Allow safe retry");
    expect(html).toContain("Deploy staging migration");
    expect(html).toContain("Approve plan");
    expect(html).toContain("Reject plan");
    expect(html).toContain("billing.charge");
    expect(html).toContain("Approve new pin");
    expect(html).toContain("Inspect payload &amp; details");
    expect(html).toContain('role="tablist"');
  });
});
