import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setStoredToken } from "../api/client";
import { useOrbitStream } from "../hooks/useOrbitStream";

function createStream(chunks: string[], keepOpen = false): ReadableStream<Uint8Array> {
  const encoder = new TextEncoder();
  return new ReadableStream<Uint8Array>({
    start(controller) {
      for (const chunk of chunks) {
        controller.enqueue(encoder.encode(chunk));
      }
      if (!keepOpen) {
        controller.close();
      }
    },
  });
}

function makeWrapper(queryClient: QueryClient) {
  return function Wrapper({ children }: { children: ReactNode }) {
    return (
      <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
    );
  };
}

describe("useOrbitStream authenticated fetch SSE", () => {
  const mockFetch = vi.fn();

  beforeEach(() => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, String(v));
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
      clear: () => {
        store.clear();
      },
    });
    vi.stubGlobal("fetch", mockFetch);
    mockFetch.mockReset();
    setStoredToken("");
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("injects Authorization Bearer and Accept text/event-stream headers with zero secrets in URL", async () => {
    setStoredToken("orb_secret_token_abc");
    const qc = new QueryClient();
    mockFetch.mockResolvedValueOnce({
      ok: true,
      status: 200,
      body: createStream([": keepalive\n\n"], true),
    });

    const { result, unmount } = renderHook(() => useOrbitStream(20), {
      wrapper: makeWrapper(qc),
    });

    await waitFor(() => {
      expect(result.current.status).toBe("connected");
    });

    expect(mockFetch).toHaveBeenCalledTimes(1);
    const [url, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("/v1/events/stream?poll_ms=250");
    expect(url).not.toContain("orb_secret_token_abc");
    const headers = init.headers as Record<string, string>;
    expect(headers.Accept).toBe("text/event-stream");
    expect(headers.Authorization).toBe("Bearer orb_secret_token_abc");
    unmount();
  });

  it("parses chunked SSE frames split mid-line and invalidates providers on provider_health_changed", async () => {
    const qc = new QueryClient();
    const invalidateSpy = vi.spyOn(qc, "invalidateQueries");
    const payload = JSON.stringify({
      seq_id: 42,
      ts: "2026-12-20T00:00:00Z",
      workflow_id: "11111111-1111-1111-1111-111111111111",
      task_id: null,
      attempt_epoch: null,
      execution_mode: "live",
      kind: "provider_health_changed",
      detail: { provider: "openai", state: "open" },
    });
    const half = Math.floor(payload.length / 2);

    mockFetch.mockResolvedValueOnce({
      ok: true,
      status: 200,
      body: createStream(
        [
          `id: 42\nevent: provider_health_changed\ndata: ${payload.slice(0, half)}`,
          `${payload.slice(half)}\n\n`,
        ],
        true,
      ),
    });

    const { result, unmount } = renderHook(() => useOrbitStream(20), {
      wrapper: makeWrapper(qc),
    });

    await waitFor(() => {
      expect(result.current.events).toHaveLength(1);
    });
    expect(result.current.lastSeqId).toBe(42);
    expect(result.current.events[0]?.kind).toBe("provider_health_changed");
    expect(invalidateSpy).toHaveBeenCalledWith({ queryKey: ["providers"] });
    unmount();
  });

  it("invalidates dashboard, workflows, tasks, approvals, providers, and analytics on event: resync", async () => {
    const qc = new QueryClient();
    const invalidateSpy = vi.spyOn(qc, "invalidateQueries");

    mockFetch.mockResolvedValueOnce({
      ok: true,
      status: 200,
      body: createStream(
        ['event: resync\ndata: {"reason":"lagged","skipped":12}\n\n'],
        true,
      ),
    });

    const { unmount } = renderHook(() => useOrbitStream(20), {
      wrapper: makeWrapper(qc),
    });

    await waitFor(() => {
      expect(invalidateSpy).toHaveBeenCalledWith({ queryKey: ["workflows"] });
    });
    for (const key of [
      "dashboardSummary",
      "dashboard",
      "workflows",
      "tasks",
      "approvals",
      "providers",
      "analytics",
    ]) {
      expect(invalidateSpy).toHaveBeenCalledWith({ queryKey: [key] });
    }
    unmount();
  });

  it("stops reconnect loop and sets status to unauthorized on HTTP 401", async () => {
    const qc = new QueryClient();
    mockFetch.mockResolvedValue({
      ok: false,
      status: 401,
      body: null,
    });

    const { result, unmount } = renderHook(() => useOrbitStream(20), {
      wrapper: makeWrapper(qc),
    });

    await waitFor(() => {
      expect(result.current.status).toBe("unauthorized");
    });
    expect(result.current.connected).toBe(false);
    await new Promise((r) => setTimeout(r, 80));
    expect(mockFetch).toHaveBeenCalledTimes(1);
    unmount();
  });

  it("carries Last-Event-ID on reconnect after receiving id: 99 and dropping stream", async () => {
    const qc = new QueryClient();
    const ev99 = JSON.stringify({
      seq_id: 99,
      ts: "2026-12-20T00:00:00Z",
      workflow_id: "11111111-1111-1111-1111-111111111111",
      task_id: null,
      attempt_epoch: null,
      execution_mode: "live",
      kind: "task_state_changed",
      detail: { to: "completed" },
    });

    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        status: 200,
        body: createStream([`id: 99\nevent: orbit_event\ndata: ${ev99}\n\n`], false),
      })
      .mockResolvedValueOnce({
        ok: true,
        status: 200,
        body: createStream([": keepalive\n\n"], true),
      });

    const { result, unmount } = renderHook(() => useOrbitStream(20), {
      wrapper: makeWrapper(qc),
    });

    await waitFor(
      () => {
        expect(mockFetch).toHaveBeenCalledTimes(2);
      },
      { timeout: 3000 },
    );

    expect(result.current.lastSeqId).toBe(99);
    const [, secondInit] = mockFetch.mock.calls[1] as [string, RequestInit];
    const secondHeaders = secondInit.headers as Record<string, string>;
    expect(secondHeaders["Last-Event-ID"]).toBe("99");
    unmount();
  });
});
