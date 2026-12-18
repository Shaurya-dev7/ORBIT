import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { App, createAppQueryClient } from "../App";

describe("ORBIT Ops UI", () => {
  it("renders Overview KPIs from /v1/dashboard/summary", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.includes("/v1/dashboard/summary")) {
          return new Response(
            JSON.stringify({
              tenant_id: "default",
              auth_mode: "local",
              health: {
                status: "ok",
                version: "0.1.0",
                sqlite_version: "3.54.1",
                wal_enabled: true,
                active_concurrency: 0,
                queued_count: 0,
              },
              metrics: {
                tasks_total: 4,
                tasks_completed: 3,
                tasks_failed: 0,
                tasks_paused: 1,
                task_success_rate: 0.75,
                recoveries_total: 1,
                recovery_success_rate: 1.0,
                measured_cost_nano_usd: 1500000,
                estimated_cost_nano_usd: 0,
                replay_avoided_cost_nano_usd: 500000,
                llm_calls_total: 5,
                llm_calls_replayed: 2,
                tool_calls_total: 1,
                tool_calls_replayed: 0,
              },
              active_tasks_count: 1,
              queued_tasks_count: 0,
              paused_tasks_count: 1,
              completed_tasks_count: 3,
              failed_tasks_count: 0,
              pending_approvals_count: 2,
              workers_online: 1,
              workers_draining: 0,
              workers_remote: 0,
              recent_events: [],
            }),
            { status: 200, headers: { "Content-Type": "application/json" } }
          );
        }
        return new Response(new ReadableStream(), { status: 200 });
      })
    );

    render(<App queryClient={createAppQueryClient()} />);
    expect(await screen.findByText("Kernel Overview")).toBeInTheDocument();
    expect(await screen.findByText("Pending Approvals")).toBeInTheDocument();
    expect(await screen.findByText("2")).toBeInTheDocument();
  });
});
