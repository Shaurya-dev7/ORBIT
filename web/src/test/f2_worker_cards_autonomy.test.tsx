import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it, vi, beforeEach } from "vitest";
import WorkerCardsPage from "../pages/WorkerCardsPage";

describe("F2 WorkerCardsPage", () => {
  beforeEach(() => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.endsWith("/v1/worker-cards")) {
          return new Response(
            JSON.stringify({
              worker_cards: [
                {
                  card_id: "card-1",
                  slug: "repo-fixer",
                  version_seq: 1,
                  card_digest: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                  model_pin: "anthropic/claude-sonnet-4",
                  max_budget_nano_usd: 100000000,
                  status: "active",
                  compiled_capabilities: [{ kind: "fs_write", path_prefix: "/src/*" }],
                  trust_states_by_risk: {
                    reversible_narrow: "manual",
                    irreversible_wide: "assisted",
                  },
                },
              ],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (url.includes("/autonomy?")) {
          return new Response(
            JSON.stringify({
              stage: "stage_b_statistical",
              by_risk: [
                {
                  action_risk_class: "reversible_narrow",
                  sample_count: 30,
                  wilson_lcb_95: 0.886,
                },
              ],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (url.endsWith("/v1/autonomy/promotions")) {
          return new Response(
            JSON.stringify({
              promotions: [
                {
                  request_id: "req-1",
                  card_digest: "aaaaaaaaaaaaaaaa",
                  action_risk_class: "irreversible_wide",
                  from_tier: "assisted",
                  to_tier: "scheduled",
                  stage: "stage_a_baseline",
                  status: "pending",
                  eligibility_snapshot: { sample_count: 30, wilson_lcb_95: 0.9 },
                },
              ],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (url.endsWith("/v1/schedules")) {
          return new Response(
            JSON.stringify({
              schedules: [
                {
                  schedule_id: "sched-12345678",
                  pinned_card_digest: "aaaaaaaaaaaaaaaa",
                  action_risk_class: "reversible_narrow",
                  audit_probe_bps: 1000,
                  run_seq: 4,
                },
              ],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (url.endsWith("/audit-log")) {
          return new Response(
            JSON.stringify({
              entries: [
                {
                  audit_id: "aud-1",
                  trigger_kind: "zero_tolerance_fault",
                  from_tier: "scheduled",
                  to_tier: "quarantined",
                  action_risk_class: "reversible_narrow",
                  actor: "kernel",
                  reason: "tamper",
                  evidence_window_reset_at: "2027-01-01T00:00:00Z",
                },
              ],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response("{}", {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }),
    );
  });

  it("renders inspector, hard-capped badge, disabled irreversible_wide approve, and fault audit trail", async () => {
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <WorkerCardsPage />
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText(/repo-fixer \(v1\)/)).toBeTruthy();
      expect(screen.getByText(/HARD-CAPPED/)).toBeTruthy();
      expect(screen.getByText(/0\.886/)).toBeTruthy();
    });

    fireEvent.click(screen.getByText(/Gate Approval Queue/));
    await waitFor(() => {
      expect(screen.getByText(/irreversible_wide/)).toBeTruthy();
    });
    const approveBtn = screen.getByRole("button", { name: "Approve" });
    expect((approveBtn as HTMLButtonElement).disabled).toBe(true);

    fireEvent.click(screen.getByText(/Schedules & Audit Trail/));
    await waitFor(() => {
      expect(screen.getByText(/zero_tolerance_fault/)).toBeTruthy();
    });
    expect(screen.getByText(/evidence_window_reset_at/)).toBeTruthy();
  });
});
