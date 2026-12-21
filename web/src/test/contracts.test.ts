import { beforeEach, describe, expect, it, vi } from "vitest";
import { orbitApi } from "../api/client";

const mockFetch = vi.fn();

describe("ORBIT Web API wire contracts", () => {
  beforeEach(() => {
    vi.stubGlobal("fetch", mockFetch);
    mockFetch.mockReset();
  });

  it("getTaskCheckpoints calls GET /v1/executions/{id}/checkpoints and parses bare array", async () => {
    const execId = "11111111-1111-1111-1111-111111111111";
    const bareArray = [
      {
        task_id: execId,
        step_key: "step_one",
        attempt_epoch: 1,
        schema_version: 1,
        kind: "step",
        payload_ref: { storage: "inline", media_type: "application/json", body: '{"ok":true}' },
        payload_digest: "a".repeat(64),
        request_digest: null,
        cost_nano_usd: 0,
        created_at: "2026-12-20T00:00:00Z",
      },
    ];
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => bareArray,
    });

    const cps = await orbitApi.getTaskCheckpoints(execId);
    expect(mockFetch).toHaveBeenCalledTimes(1);
    const [url, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(url).toBe(`/v1/executions/${execId}/checkpoints`);
    expect(init.method).toBeUndefined();
    expect(Array.isArray(cps)).toBe(true);
    expect(cps).toHaveLength(1);
    expect(cps[0].step_key).toBe("step_one");
    expect((cps[0] as unknown as Record<string, unknown>).checkpoint_id).toBeUndefined();
  });

  it("replayTask calls POST /v1/executions/{id}/replay with mode", async () => {
    const execId = "22222222-2222-2222-2222-222222222222";
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        replay_task_id: "33333333-3333-3333-3333-333333333333",
        source_task_id: execId,
        mode: "recorded_replay",
        status: "queued",
      }),
    });

    const res = await orbitApi.replayTask(execId, "recorded_replay");
    const [url, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(url).toBe(`/v1/executions/${execId}/replay`);
    expect(init.method).toBe("POST");
    expect(JSON.parse(String(init.body))).toEqual({ mode: "recorded_replay" });
    expect(res.source_task_id).toBe(execId);
  });

  it("resolveEffect sends ResolveEffectRequest with human_approval source and failed_safe", async () => {
    const effectId = "44444444-4444-4444-4444-444444444444";
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        effect_id: effectId,
        task_id: "11111111-1111-1111-1111-111111111111",
        attempt_epoch: 1,
        status: "failed_safe",
        idempotency_key: "pay-1",
        updated_at: "2026-12-20T00:00:00Z",
      }),
    });

    await orbitApi.resolveEffect(effectId, "failed_safe", "web_operator", "verified non-execution");
    const [url, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(url).toBe(`/v1/effects/${effectId}/resolve`);
    expect(init.method).toBe("POST");
    expect(JSON.parse(String(init.body))).toEqual({
      source: {
        source: "human_approval",
        actor: "web_operator",
        note: "verified non-execution",
      },
      resolved_status: "failed_safe",
    });
  });

  it("approveToolPin sends ApproveToolPinRequest with pinned_definition_digest", async () => {
    const toolId = "55555555-5555-5555-5555-555555555555";
    const digest = "b".repeat(64);
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        tool_id: toolId,
        name: "mcp_portfolio",
        kind: "mcp",
        pinned_definition_digest: digest,
        trust_level: "trusted",
        side_effect_class: "read_only",
        quarantined: false,
      }),
    });

    await orbitApi.approveToolPin(toolId, digest);
    const [url, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(url).toBe(`/v1/tools/${toolId}/approve-pin`);
    expect(init.method).toBe("POST");
    expect(JSON.parse(String(init.body))).toEqual({
      pinned_definition_digest: digest,
    });
  });

  it("submitTask populates required workflow_id, idempotency_key, and input defaults", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        task_id: "66666666-6666-6666-6666-666666666666",
        workflow_id: "77777777-7777-7777-7777-777777777777",
        agent_id: "88888888-8888-8888-8888-888888888888",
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

    await orbitApi.submitTask({
      agent_id: "88888888-8888-8888-8888-888888888888",
      agent_version: "1.0.0",
    });

    const [url, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("/v1/tasks");
    expect(init.method).toBe("POST");
    const sent = JSON.parse(String(init.body)) as Record<string, unknown>;
    expect(typeof sent.workflow_id).toBe("string");
    expect((sent.workflow_id as string).length).toBeGreaterThan(10);
    expect(typeof sent.idempotency_key).toBe("string");
    expect((sent.idempotency_key as string).length).toBeGreaterThan(5);
    expect(sent.input).toEqual({});
    expect(sent.priority).toBe("normal");
    expect(sent.requested_capabilities).toEqual([]);
  });

  it("searchState posts to /v1/state/search and returns SearchStateResponse", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        query: "billing",
        total_hits: 1,
        hits: [
          {
            scope: "workflow",
            scope_id: "wf-1",
            key: "design_doc",
            version: 1,
            summary: "Billing architecture",
            tags: ["billing"],
            snippet: "...billing...",
            score: 1.2,
            offloaded: false,
            artifact_ref: null,
            taint_state: { status: "clean" },
            updated_at: "2026-12-20T00:00:00Z",
          },
        ],
        tainted_by_results: false,
        taint_sources: [],
      }),
    });

    const res = await orbitApi.searchState({ query: "billing", scope: "workflow", scope_id: "wf-1" });
    const [url, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("/v1/state/search");
    expect(init.method).toBe("POST");
    expect(JSON.parse(String(init.body))).toEqual({
      query: "billing",
      scope: "workflow",
      scope_id: "wf-1",
    });
    expect(res.total_hits).toBe(1);
    expect(res.hits[0]?.key).toBe("design_doc");
  });
});
