import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it, vi, beforeEach } from "vitest";
import WorkerCardsPage from "../pages/WorkerCardsPage";

function renderWorkerCards() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <MemoryRouter>
      <QueryClientProvider client={qc}>
        <WorkerCardsPage />
      </QueryClientProvider>
    </MemoryRouter>,
  );
}

describe("F2 WorkerCardsPage", () => {
  beforeEach(() => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = (init?.method ?? "GET").toUpperCase();
        if (url.endsWith("/evaluate-drift") && method === "POST") {
          return new Response(
            JSON.stringify({ error: "drift engine unavailable" }),
            { status: 500, headers: { "content-type": "application/json" } },
          );
        }
        if (url.endsWith("/trigger") && method === "POST") {
          return new Response(
            JSON.stringify({
              dispatched: true,
              audit_probe: true,
              task_id: "task-probe-42",
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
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
                  max_steps: 24,
                  status: "active",
                  compiled_capabilities: [{ kind: "fs_write", path_prefix: "/src/*" }],
                  trust_states_by_risk: {
                    reversible_narrow: "manual",
                    irreversible_wide: "assisted",
                  },
                },
                {
                  card_id: "card-2",
                  slug: "legacy-helper",
                  version_seq: 2,
                  card_digest: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                  model_pin: "openai/gpt-4o",
                  max_budget_nano_usd: 50000000,
                  status: "revoked",
                  compiled_capabilities: [],
                  trust_states_by_risk: {
                    reversible_narrow: "quarantined",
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
    renderWorkerCards();

    await waitFor(() => {
      expect(screen.getByText(/repo-fixer \(v1\)/)).toBeTruthy();
      expect(screen.getByText(/HARD-CAPPED/)).toBeTruthy();
      expect(screen.getByText(/0\.886/)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("tab", { name: /Gate Approval Queue/i }));
    await waitFor(() => {
      expect(screen.getByText("irreversible_wide")).toBeTruthy();
      expect(
        screen.getByText(/Hard-capped: irreversible_wide can never be promoted to scheduled\./),
      ).toBeTruthy();
    });
    const approveBtn = screen.getByRole("button", { name: "Approve" });
    expect((approveBtn as HTMLButtonElement).disabled).toBe(true);

    fireEvent.click(screen.getByRole("tab", { name: /Schedules & Audit Trail/i }));
    await waitFor(() => {
      expect(screen.getByText(/zero_tolerance_fault/)).toBeTruthy();
      expect(screen.getByText(/10% probe \(1000 bps\)/)).toBeTruthy();
    });
    expect(screen.getByText(/evidence_window_reset_at/)).toBeTruthy();
  });

  it("filters cards by search/status, copies digest, confirms revoke inline, and shows mutation error banner", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    renderWorkerCards();

    await waitFor(() => {
      expect(screen.getByText("repo-fixer v1")).toBeInTheDocument();
      expect(screen.getByText("legacy-helper v2")).toBeInTheDocument();
    });

    // Search filter + clear button
    const search = screen.getByRole("searchbox", { name: /Filter worker cards/i });
    fireEvent.change(search, { target: { value: "legacy" } });
    expect(screen.queryByText("repo-fixer v1")).not.toBeInTheDocument();
    expect(screen.getByText("legacy-helper v2")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Clear search/i }));
    expect(screen.getByText("repo-fixer v1")).toBeInTheDocument();

    // Status filter
    fireEvent.click(screen.getByRole("button", { name: "revoked" }));
    expect(screen.queryByText("repo-fixer v1")).not.toBeInTheDocument();
    expect(screen.getByText("legacy-helper v2")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "all" }));

    // Copy card digest
    fireEvent.click(screen.getByRole("button", { name: /Copy card digest/i }));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    });

    // Inline revoke confirmation requires non-empty reason
    fireEvent.click(screen.getByRole("button", { name: "Revoke Card" }));
    const confirmRevokeBtn = screen.getByRole("button", { name: "Confirm Revoke" });
    expect(confirmRevokeBtn).toBeDisabled();
    fireEvent.change(screen.getByLabelText("Revocation reason"), {
      target: { value: "rotated policy" },
    });
    expect(confirmRevokeBtn).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByLabelText("Revocation reason")).not.toBeInTheDocument();

    // Failed drift evaluation surfaces inline role="alert" error banner
    fireEvent.click(screen.getByRole("button", { name: /Evaluate Drift/i }));
    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(/Action failed/i);
    });
  });

  it("disables Trigger Now while pending and shows task link with AUDIT_PROBE badge", async () => {
    let resolveTrigger!: () => void;
    const baseFetch = globalThis.fetch as ReturnType<typeof vi.fn>;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        if (url.endsWith("/trigger")) {
          await new Promise<void>((resolve) => {
            resolveTrigger = resolve;
          });
          return new Response(
            JSON.stringify({
              dispatched: true,
              audit_probe: true,
              task_id: "task-probe-42",
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return baseFetch(input, init);
      }),
    );

    renderWorkerCards();
    await waitFor(() => {
      expect(screen.getByText(/repo-fixer \(v1\)/)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("tab", { name: /Schedules & Audit Trail/i }));
    const triggerBtn = await screen.findByRole("button", { name: "Trigger Now" });
    fireEvent.click(triggerBtn);

    await waitFor(() => {
      const pendingBtn = screen.getByRole("button", { name: /Triggering/i });
      expect(pendingBtn).toBeDisabled();
    });

    resolveTrigger();

    await waitFor(() => {
      expect(screen.getByText("AUDIT_PROBE")).toBeInTheDocument();
      const taskLink = screen.getByRole("link", { name: /task: task-probe-4/i });
      expect(taskLink).toHaveAttribute("href", "/tasks/task-probe-42");
    });
  });

  it("formats mcp_tool capability chips with server.tool scope and disables Trigger Now on revoked cards", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.endsWith("/v1/worker-cards")) {
          return new Response(
            JSON.stringify({
              worker_cards: [
                {
                  card_id: "card-rev",
                  slug: "revoked-bot",
                  version_seq: 1,
                  card_digest: "cccccccccccccccccccccccccccccccc",
                  model_pin: "anthropic/claude-sonnet-4",
                  max_budget_nano_usd: 10000000,
                  status: "revoked",
                  compiled_capabilities: [
                    { kind: "mcp_tool", server: "github", tool: "open_pr" },
                  ],
                  trust_states_by_risk: { reversible_narrow: "manual" },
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
                  schedule_id: "sched-rev-1",
                  card_id: "card-rev",
                  pinned_card_digest: "cccccccccccccccccccccccccccccccc",
                  action_risk_class: "reversible_narrow",
                  audit_probe_bps: 1000,
                  run_seq: 1,
                },
              ],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response(JSON.stringify({ by_risk: [], promotions: [], entries: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }),
    );

    renderWorkerCards();
    await waitFor(() => {
      expect(screen.getByText("mcp_tool:github.open_pr")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("tab", { name: /Schedules & Audit Trail/i }));
    await waitFor(() => {
      expect(screen.getByText("Card revoked — dispatch blocked")).toBeInTheDocument();
    });
    expect(screen.getByRole("button", { name: "Trigger Now" })).toBeDisabled();
  });
});
