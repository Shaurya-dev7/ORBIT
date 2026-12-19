import { describe, expect, it, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import App from "../App";

const mockFetch = vi.fn();

beforeEach(() => {
  vi.stubGlobal("fetch", mockFetch);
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
            active_concurrency: 1,
            queued_count: 0,
            storage: { backend: "sqlite" },
          },
          metrics: {
            tasks_total: 4,
            tasks_completed: 2,
            tasks_failed: 0,
            tasks_paused: 1,
            task_success_rate: 0.5,
            recoveries_total: 1,
            recovery_success_rate: 1.0,
            measured_cost_nano_usd: 1500000,
            estimated_cost_nano_usd: 0,
            replay_avoided_cost_nano_usd: 800000,
            llm_calls_total: 4,
            llm_calls_replayed: 2,
            tool_calls_total: 1,
            tool_calls_replayed: 0,
          },
          active_tasks_count: 1,
          queued_tasks_count: 0,
          paused_tasks_count: 1,
          completed_tasks_count: 2,
          failed_tasks_count: 0,
          pending_approvals_count: 1,
          workers_online: 1,
          workers_draining: 0,
          workers_remote: 0,
          recent_events: [],
        }),
      });
    }
    if (url.includes("/v1/workflows")) {
      return Promise.resolve({
        ok: true,
        json: async () => ({
          workflows: [
            {
              workflow_id: "wf-alpha-001",
              status: "running",
              total_tasks: 4,
              completed_tasks: 2,
              running_tasks: 1,
              paused_tasks: 1,
              failed_tasks: 0,
              progress_pct: 50,
              started_at: "2026-12-19T00:00:00Z",
              elapsed_ms: 4000,
              eta_ms: 4000,
              active_agents: [],
              spent_nano_usd: 1500000,
              saved_nano_usd: 800000,
              tokens_total: 2400,
            },
          ],
        }),
      });
    }
    if (url.includes("/v1/analytics/timeseries")) {
      return Promise.resolve({
        ok: true,
        json: async () => ({
          range: "24h",
          totals: {
            spent_measured_nano_usd: 1500000,
            spent_estimated_nano_usd: 0,
            saved_replay_nano_usd: 800000,
            saved_cache_nano_usd: 200000,
            total_saved_nano_usd: 1000000,
            input_tokens: 1800,
            output_tokens: 600,
            cached_tokens: 900,
            tokens_per_sec_recent: 42.5,
            cost_per_completed_task_nano_usd: 750000,
            context_offloaded_bytes: 16384,
            tasks_completed: 2,
            tasks_failed: 0,
          },
          safety_shield: {
            crashes_recovered: 1,
            outcome_unknown_paused: 1,
            watchdog_loops_stopped: 0,
            taint_blocks: 0,
            mcp_rugpulls_quarantined: 0,
            capability_denials: 0,
            provider_failovers: 1,
          },
          buckets: [],
          by_provider: [],
          by_model: [],
        }),
      });
    }
    return Promise.resolve({
      ok: true,
      json: async () => ({
        tasks: [],
        workers: [],
        providers: [],
        models: [],
        tenants: [],
        keys: [],
        outcome_unknown_effects: [],
        pending_plans: [],
        quarantined_tools: [],
      }),
    });
  });
});

describe("ORBIT Web Ops Console", () => {
  it("renders Overview KPIs, active workflow ETA, and opens Ctrl+K Command Palette", async () => {
    render(<App />);

    await waitFor(() => {
      expect(screen.getByText("Kernel Operations Overview")).toBeInTheDocument();
    });

    await waitFor(() => {
      expect(screen.getByText("2/4 tasks (50%)")).toBeInTheDocument();
    });

    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    expect(
      screen.getByPlaceholderText("Jump to page or run action...")
    ).toBeInTheDocument();

    fireEvent.click(screen.getByText("Go to Analytics & Savings"));
    await waitFor(() => {
      expect(screen.getByText("Analytics, Cost & Savings")).toBeInTheDocument();
    });
  });
});
