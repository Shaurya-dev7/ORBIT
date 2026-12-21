import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import App from "../App";

const mockFetch = vi.fn();

beforeEach(() => {
  vi.stubGlobal("fetch", mockFetch);
  window.history.pushState({}, "", "/");
  mockFetch.mockImplementation((input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes("/v1/events/stream")) {
      return new Promise(() => {});
    }
    if (url.includes("/v1/dashboard/summary")) {
      return Promise.resolve({
        ok: true,
        json: async () => ({
          tenant_id: "default",
          auth_mode: "local",
          health: {
            status: "ok",
            version: "1.0.0",
            sqlite_version: "3.54.1",
            wal_enabled: true,
            active_concurrency: 0,
            queued_count: 0,
            storage: { backend: "sqlite" },
          },
          metrics: {
            tasks_total: 1,
            tasks_completed: 1,
            tasks_failed: 0,
            tasks_paused: 0,
            task_success_rate: 1.0,
            recoveries_total: 0,
            recovery_success_rate: 1.0,
            measured_cost_nano_usd: 0,
            estimated_cost_nano_usd: 0,
            replay_avoided_cost_nano_usd: 0,
            llm_calls_total: 1,
            llm_calls_replayed: 0,
            tool_calls_total: 0,
            tool_calls_replayed: 0,
          },
          active_tasks_count: 0,
          queued_tasks_count: 0,
          paused_tasks_count: 0,
          completed_tasks_count: 1,
          failed_tasks_count: 0,
          pending_approvals_count: 0,
          workers_online: 1,
          workers_draining: 0,
          workers_remote: 0,
          recent_events: [],
        }),
      });
    }
    if (url.includes("/v1/state/search")) {
      return Promise.resolve({
        ok: true,
        json: async () => ({
          query: "billing",
          total_hits: 1,
          hits: [
            {
              scope: "workflow",
              scope_id: "wf-1",
              key: "billing_arch",
              version: 2,
              summary: "Hybrid RRF billing architecture summary",
              tags: ["billing", "rrf"],
              snippet: "...hybrid rrf...",
              score: 0.0328,
              bm25_score: 1.4,
              vector_score: 0.94,
              match_mode: "hybrid_rrf",
              offloaded: false,
              artifact_ref: null,
              hydrated_value: { service: "stripe-ledger", rrf_k: 60 },
              hydrated_truncated: false,
              taint_state: { level: "clean" },
              updated_at: "2026-12-21T00:00:00Z",
            },
          ],
          tainted_by_results: false,
          taint_sources: [],
        }),
      });
    }
    if (url.includes("/v1/providers")) {
      return Promise.resolve({
        ok: true,
        json: async () => ({
          providers: [
            {
              provider_id: "nvidia",
              display_name: "NVIDIA NIM",
              protocol: "open_ai_compatible",
              base_url: "https://integrate.api.nvidia.com/v1",
              auth_scheme: { kind: "bearer" },
              configured: true,
              enabled: true,
              health: {
                circuit_state: "closed",
                ewma_latency_ms: 420,
                ewma_ttft_ms: 145,
                ewma_tpot_ms: 18.4,
                error_rate: 0,
                in_flight: 1,
                cooldown_remaining_secs: 0,
                total_requests: 10,
                total_failures: 0,
                total_rate_limits: 0,
                peak_ewma_score: 420,
              },
            },
          ],
        }),
      });
    }
    if (url.includes("/v1/models")) {
      return Promise.resolve({ ok: true, json: async () => ({ models: [] }) });
    }
    if (url.includes("/v1/tasks/task-u42/steering")) {
      return Promise.resolve({
        ok: true,
        json: async () => ({ task_id: "task-u42", directives: [] }),
      });
    }
    if (url.includes("/v1/tasks/task-u42")) {
      return Promise.resolve({
        ok: true,
        json: async () => ({
          task_id: "task-u42",
          workflow_id: "wf-u42",
          agent_id: "agent-u42",
          agent_version: "1.0.0",
          priority: "normal",
          state: "completed",
          attempt_epoch: 1,
          execution_mode: "live",
          required_tags: [],
          created_at: "2026-12-21T00:00:00Z",
          updated_at: "2026-12-21T00:00:00Z",
        }),
      });
    }
    if (url.includes("/v1/executions/task-u42/events")) {
      return Promise.resolve({
        ok: true,
        json: async () => ({
          events: [
            {
              seq_id: 1,
              ts: "2026-12-21T00:00:01Z",
              kind: "quarantined_extraction_completed",
              detail: { have_enough_information: true },
            },
            {
              seq_id: 2,
              ts: "2026-12-21T00:00:02Z",
              kind: "pii_redacted",
              detail: { direction: "outbound", total_redactions: 2 },
            },
          ],
        }),
      });
    }
    if (url.includes("/v1/executions/task-u42/effects")) {
      return Promise.resolve({ ok: true, json: async () => ({ effects: [] }) });
    }
    if (url.includes("/v1/executions/task-u42/checkpoints")) {
      return Promise.resolve({ ok: true, json: async () => [] });
    }
    return Promise.resolve({ ok: true, json: async () => ({ workflows: [], tasks: [] }) });
  });
});

describe("Phase U4.2 Web Ops Console upgrades", () => {
  it("MemoryPage invokes POST /v1/state/search with hydrate_top_k and renders hybrid_rrf + hydrated_value", async () => {
    window.history.pushState({}, "", "/memory");
    render(<App />);

    const searchInput = await screen.findByPlaceholderText(/Search summaries, keys/i);
    fireEvent.change(searchInput, { target: { value: "billing" } });
    fireEvent.click(screen.getByRole("button", { name: /^Search$/i }));

    await waitFor(() => {
      expect(screen.getByText("billing_arch")).toBeInTheDocument();
    });
    expect(screen.getByText("hybrid_rrf")).toBeInTheDocument();
    expect(screen.getByText("Hybrid RRF billing architecture summary")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Hydrated Payload/i }));
    await waitFor(() => {
      expect(screen.getByText(/"stripe-ledger"/)).toBeInTheDocument();
    });

    const searchCall = mockFetch.mock.calls.find(([u]) => String(u).includes("/v1/state/search"));
    expect(searchCall).toBeDefined();
    const parsedBody = JSON.parse(String((searchCall?.[1] as RequestInit)?.body ?? "{}"));
    expect(parsedBody.hydrate_top_k).toBe(3);
  });

  it("ProvidersPage renders TTFT and TPOT metrics cleanly", async () => {
    window.history.pushState({}, "", "/providers");
    render(<App />);

    await waitFor(() => {
      expect(screen.getByText("NVIDIA NIM")).toBeInTheDocument();
    });
    expect(screen.getByText("TTFT / TPOT")).toBeInTheDocument();
    expect(screen.getByText(/145 ms \/ 18\.4 ms\/tok/)).toBeInTheDocument();
  });

  it("TaskDetailPage renders pii_redacted and quarantined_extraction_completed badges", async () => {
    window.history.pushState({}, "", "/tasks/task-u42");
    render(<App />);

    await waitFor(() => {
      expect(screen.getByText(/Q-LLM Extract · Sufficient/i)).toBeInTheDocument();
    });
    expect(screen.getByText(/PII Redacted · outbound \(2\)/i)).toBeInTheDocument();
  });
});
