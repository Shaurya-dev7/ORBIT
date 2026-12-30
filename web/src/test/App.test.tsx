import { describe, expect, it, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import App from "../App";
import type { SteeringDirectiveDto } from "../api/types";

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
              input_tokens: 1800,
              output_tokens: 600,
              replayed_calls: 0,
              cache_hits: 0,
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

  it("renders TaskDetailPage Live Steer Bar and submits POST /v1/tasks/:id/steer", async () => {
    const taskId = "11111111-1111-1111-1111-111111111111";
    window.history.pushState({}, "", `/tasks/${taskId}`);

    const directives: SteeringDirectiveDto[] = [
      {
        directive_id: "d-consumed-1",
        task_id: taskId,
        source: "watchdog",
        actor: "orbit-watchdog",
        message: "Pivot away from failing arg",
        status: "consumed",
        created_at: "2026-12-19T00:00:00Z",
        consumed_at: "2026-12-19T00:00:02Z",
        consumed_attempt_epoch: 1,
      },
    ];

    mockFetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/v1/events/stream")) {
        return new Promise(() => {});
      }
      if (url.includes(`/v1/tasks/${taskId}/steer`) && init?.method === "POST") {
        const parsed = JSON.parse(String(init.body ?? "{}")) as { message: string };
        const created = {
          directive_id: "d-pending-2",
          task_id: taskId,
          source: "human",
          actor: "local",
          message: parsed.message,
          status: "pending",
          created_at: "2026-12-19T00:01:00Z",
          consumed_at: null,
          consumed_attempt_epoch: null,
        };
        directives.push(created);
        return Promise.resolve({ ok: true, json: async () => created });
      }
      if (url.includes(`/v1/tasks/${taskId}/steering`)) {
        return Promise.resolve({
          ok: true,
          json: async () => ({ task_id: taskId, directives: [...directives] }),
        });
      }
      if (url.endsWith(`/v1/tasks/${taskId}`)) {
        return Promise.resolve({
          ok: true,
          json: async () => ({
            task_id: taskId,
            workflow_id: "wf-1",
            agent_id: "ag-1",
            agent_version: "1.0.0",
            priority: "normal",
            state: "running",
            attempt_epoch: 1,
            execution_mode: "live",
            required_tags: [],
            created_at: "2026-12-19T00:00:00Z",
            updated_at: "2026-12-19T00:00:00Z",
          }),
        });
      }
      if (url.includes(`/v1/tasks/${taskId}/checkpoints`) || url.includes(`/v1/executions/${taskId}/checkpoints`)) {
        return Promise.resolve({ ok: true, json: async () => [] });
      }
      return Promise.resolve({
        ok: true,
        json: async () => ({
          events: [],
          effects: [],
          pending_approvals_count: 0,
        }),
      });
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByText("Live Steer Bar")).toBeInTheDocument();
    });
    expect(screen.getByText("Pivot away from failing arg")).toBeInTheDocument();
    expect(screen.getByText(/consumed · e1/i)).toBeInTheDocument();

    const input = screen.getByPlaceholderText(
      "Inject live steering directive for next LLM turn..."
    );
    fireEvent.change(input, { target: { value: "Use ripgrep instead of find" } });
    fireEvent.click(screen.getByText("Send Directive"));

    await waitFor(() => {
      expect(screen.getByText("Use ripgrep instead of find")).toBeInTheDocument();
    });
    expect(screen.getByText("pending")).toBeInTheDocument();
  });

  it("renders ProvidersPage live circuit health, cooldown countdown, and Degraded filter", async () => {
    window.history.pushState({}, "", "/providers");
    mockFetch.mockImplementation((input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/v1/events/stream")) {
        return new Promise(() => {});
      }
      if (url.includes("/v1/providers")) {
        return Promise.resolve({
          ok: true,
          json: async () => ({
            providers: [
              {
                provider_id: "fast-openai",
                display_name: "Fast OpenAI",
                protocol: "open_ai_compatible",
                base_url: "https://api.openai.com/v1",
                env_api_key_names: ["OPENAI_API_KEY"],
                auth_scheme: { kind: "bearer" },
                default_headers: {},
                default_rpm: 500,
                default_tpm: 1000000,
                enabled: true,
                builtin: true,
                configured: true,
                health: {
                  circuit_state: "closed",
                  ewma_latency_ms: 42.3,
                  error_rate: 0.0,
                  in_flight: 1,
                  cooldown_remaining_secs: 0,
                  remaining_requests: 120,
                  remaining_tokens: 50000,
                  total_requests: 15,
                  total_failures: 0,
                  total_rate_limits: 0,
                  peak_ewma_score: 84.6,
                },
              },
              {
                provider_id: "cooled-groq",
                display_name: "Cooled Groq",
                protocol: "open_ai_compatible",
                base_url: "https://api.groq.com/openai/v1",
                env_api_key_names: ["GROQ_API_KEY"],
                auth_scheme: { kind: "bearer" },
                default_headers: {},
                default_rpm: 30,
                default_tpm: 100000,
                enabled: true,
                builtin: true,
                configured: true,
                health: {
                  circuit_state: "open",
                  ewma_latency_ms: 310.0,
                  error_rate: 0.25,
                  in_flight: 0,
                  cooldown_remaining_secs: 28,
                  remaining_requests: 0,
                  remaining_tokens: 0,
                  total_requests: 8,
                  total_failures: 2,
                  total_rate_limits: 2,
                  peak_ewma_score: 542.5,
                },
              },
            ],
          }),
        });
      }
      if (url.includes("/v1/models")) {
        return Promise.resolve({
          ok: true,
          json: async () => ({ models: [] }),
        });
      }
      return Promise.resolve({
        ok: true,
        json: async () => ({
          status: "ok",
          version: "1.0.0",
          sqlite_version: "3.54.1",
          wal_enabled: true,
          active_concurrency: 0,
          queued_count: 0,
          storage: { backend: "sqlite" },
        }),
      });
    });

    render(<App />);

    await waitFor(
      () => {
        expect(screen.getByText("Fast OpenAI")).toBeInTheDocument();
      },
      { timeout: 5000 }
    );
    expect(screen.getByText("Cooled Groq")).toBeInTheDocument();
    expect(screen.getByText("Open · 28s")).toBeInTheDocument();
    expect(screen.getByText("42 ms")).toBeInTheDocument();
    expect(screen.getByText("120 req left")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Degraded/i }));
    await waitFor(() => {
      expect(screen.queryByText("Fast OpenAI")).not.toBeInTheDocument();
    });
    expect(screen.getByText("Cooled Groq")).toBeInTheDocument();
  });

  it("renders AnalyticsPage Context & Tool Efficiency compaction and batch metrics", async () => {
    window.history.pushState({}, "", "/analytics");
    mockFetch.mockImplementation((input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/v1/events/stream")) {
        return new Promise(() => {});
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
              compactions_triggered: 3,
              compaction_tokens_saved: 4200,
              tool_batches_executed: 5,
              tool_batch_items_executed: 24,
            },
            safety_shield: {
              crashes_recovered: 0,
              outcome_unknown_paused: 0,
              watchdog_loops_stopped: 0,
              taint_blocks: 0,
              mcp_rugpulls_quarantined: 0,
              capability_denials: 0,
              provider_failovers: 0,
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
          status: "ok",
          version: "1.0.0",
          sqlite_version: "3.54.1",
          wal_enabled: true,
          active_concurrency: 0,
          queued_count: 0,
          storage: { backend: "sqlite" },
        }),
      });
    });

    render(<App />);

    await waitFor(
      () => {
        expect(screen.getByText("Compaction Tokens Saved")).toBeInTheDocument();
      },
      { timeout: 5000 }
    );
    fireEvent.click(screen.getByRole("button", { name: "7d" }));
    await waitFor(
      () => {
        expect(screen.getByText("4,200")).toBeInTheDocument();
      },
      { timeout: 5000 }
    );
    expect(screen.getByText(/3 compactions/i)).toBeInTheDocument();
    expect(screen.getByText("Parallel Tool Batches")).toBeInTheDocument();
    expect(screen.getByText("24 concurrent read-only calls")).toBeInTheDocument();
  });

  it("renders TaskDetailPage bare-array checkpoints and triggers POST /v1/executions/:id/replay", async () => {
    const taskId = "99999999-9999-9999-9999-999999999999";
    window.history.pushState({}, "", `/tasks/${taskId}`);
    const replayCalls: Array<{ url: string; body: unknown }> = [];

    mockFetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/v1/events/stream")) return new Promise(() => {});
      if (url.endsWith(`/v1/tasks/${taskId}`)) {
        return Promise.resolve({
          ok: true,
          json: async () => ({
            task_id: taskId,
            workflow_id: "wf-replay",
            agent_id: "ag-replay",
            agent_version: "1.0.0",
            priority: "normal",
            state: "completed",
            attempt_epoch: 1,
            execution_mode: "live",
            required_tags: [],
            created_at: "2026-12-20T00:00:00Z",
            updated_at: "2026-12-20T00:00:05Z",
          }),
        });
      }
      if (url.endsWith(`/v1/executions/${taskId}/checkpoints`)) {
        return Promise.resolve({
          ok: true,
          json: async () => [
            {
              task_id: taskId,
              step_key: "durable_step_a",
              attempt_epoch: 1,
              schema_version: 1,
              kind: "step",
              payload_ref: { storage: "inline", media_type: "application/json", body: '{"count":42}' },
              payload_digest: "c".repeat(64),
              request_digest: null,
              cost_nano_usd: 0,
              created_at: "2026-12-20T00:00:01Z",
            },
          ],
        });
      }
      if (url.endsWith(`/v1/executions/${taskId}/replay`) && init?.method === "POST") {
        replayCalls.push({ url, body: JSON.parse(String(init.body ?? "{}")) });
        return Promise.resolve({
          ok: true,
          json: async () => ({
            replay_task_id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
            source_task_id: taskId,
            mode: "recorded_replay",
            status: "queued",
          }),
        });
      }
      return Promise.resolve({
        ok: true,
        json: async () => ({ events: [], effects: [], directives: [], pending_approvals_count: 0 }),
      });
    });

    render(<App />);
    await waitFor(() => {
      expect(screen.getByText("durable_step_a")).toBeInTheDocument();
    });
    expect(screen.getByText(/"count": 42/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Recorded Replay/i }));
    await waitFor(() => {
      expect(replayCalls).toHaveLength(1);
    });
    expect(replayCalls[0]).toEqual({
      url: `/v1/executions/${taskId}/replay`,
      body: { mode: "recorded_replay" },
    });
  });

  it("ApprovalsPage sends failed_safe ResolveEffectRequest and pinned_definition_digest ApproveToolPinRequest", async () => {
    window.history.pushState({}, "", "/approvals");
    const effectId = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
    const toolId = "cccccccc-cccc-cccc-cccc-cccccccccccc";
    const digest = "d".repeat(64);
    const postCalls: Array<{ url: string; body: unknown }> = [];

    mockFetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/v1/events/stream")) return new Promise(() => {});
      if (url.includes("/v1/approvals/pending")) {
        return Promise.resolve({
          ok: true,
          json: async () => ({
            outcome_unknown_effects: [
              {
                effect_id: effectId,
                task_id: "11111111-1111-1111-1111-111111111111",
                attempt_epoch: 1,
                status: "outcome_unknown",
                idempotency_key: "payout-42",
                updated_at: "2026-12-20T00:00:00Z",
              },
            ],
            pending_plans: [],
            quarantined_tools: [
              {
                tool_id: toolId,
                name: "mcp_portfolio",
                kind: "mcp",
                pinned_definition_digest: digest,
                trust_level: "trusted",
                side_effect_class: "read_only",
                quarantined: true,
              },
            ],
          }),
        });
      }
      if (init?.method === "POST") {
        postCalls.push({ url, body: JSON.parse(String(init.body ?? "{}")) });
        return Promise.resolve({ ok: true, json: async () => ({}) });
      }
      return Promise.resolve({ ok: true, json: async () => ({ pending_approvals_count: 2 }) });
    });

    render(<App />);
    await waitFor(() => {
      expect(screen.getByText("payout-42")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: /Mark Failed Safe/i }));
    await waitFor(() => {
      expect(postCalls.some((c) => c.url === `/v1/effects/${effectId}/resolve`)).toBe(true);
    });
    const effCall = postCalls.find((c) => c.url === `/v1/effects/${effectId}/resolve`);
    expect(effCall?.body).toEqual({
      source: {
        source: "human_approval",
        actor: "web_operator",
        note: "Resolved as failed_safe from Approvals Queue",
      },
      resolved_status: "failed_safe",
    });

    fireEvent.click(screen.getByRole("button", { name: /Approve Updated Pin/i }));
    await waitFor(() => {
      expect(postCalls.some((c) => c.url === `/v1/tools/${toolId}/approve-pin`)).toBe(true);
    });
    const pinCall = postCalls.find((c) => c.url === `/v1/tools/${toolId}/approve-pin`);
    expect(pinCall?.body).toEqual({ pinned_definition_digest: digest });
  });

  it("WorkflowsPage Submit Task dispatches complete SubmitTaskRequest payload", async () => {
    window.history.pushState({}, "", "/workflows");
    const agentId = "dddddddd-dddd-dddd-dddd-dddddddddddd";
    const taskPosts: Array<Record<string, unknown>> = [];

    mockFetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/v1/events/stream")) return new Promise(() => {});
      if (url.includes("/v1/agents")) {
        return Promise.resolve({
          ok: true,
          json: async () => ({
            agents: [
              {
                agent_id: agentId,
                version: "1.0.0",
                name: "demo-mock",
                runtime: "mock",
                entrypoint: "mock",
                status: "active",
              },
            ],
          }),
        });
      }
      if (url.endsWith("/v1/tasks") && init?.method === "POST") {
        taskPosts.push(JSON.parse(String(init.body ?? "{}")) as Record<string, unknown>);
        return Promise.resolve({
          ok: true,
          json: async () => ({
            task_id: "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee",
            workflow_id: "ffffffff-ffff-ffff-ffff-ffffffffffff",
            agent_id: agentId,
            agent_version: "1.0.0",
            priority: "normal",
            state: "queued",
            attempt_epoch: 0,
            execution_mode: "live",
            required_tags: [],
            created_at: "2026-12-20T00:00:00Z",
            updated_at: "2026-12-20T00:00:00Z",
          }),
        });
      }
      return Promise.resolve({
        ok: true,
        json: async () => ({ workflows: [], tasks: [], pending_approvals_count: 0 }),
      });
    });

    render(<App />);
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Submit Task/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: /Submit Task/i }));
    await waitFor(() => {
      expect(screen.getByText("Dispatch New Task")).toBeInTheDocument();
    });

    const agentInput = screen.getByPlaceholderText("Paste registered agent_id");
    fireEvent.change(agentInput, { target: { value: agentId } });
    fireEvent.click(screen.getByRole("button", { name: /Enqueue Task/i }));

    await waitFor(() => {
      expect(taskPosts).toHaveLength(1);
    });
    expect(taskPosts[0].agent_id).toBe(agentId);
    expect(taskPosts[0].agent_version).toBe("1.0.0");
    expect(typeof taskPosts[0].workflow_id).toBe("string");
    expect(typeof taskPosts[0].idempotency_key).toBe("string");
    expect(taskPosts[0].input).toEqual({ source: "web_console" });
  });
});
