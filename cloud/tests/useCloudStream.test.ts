import { describe, expect, it } from "vitest";
import { parseSseBlock, runCloudSseLoop, type CloudStreamEvent } from "../src/lib/useCloudStream";

function sseStreamFromChunks(chunks: string[]): ReadableStream<Uint8Array> {
  const enc = new TextEncoder();
  return new ReadableStream<Uint8Array>({
    start(controller) {
      for (const c of chunks) {
        controller.enqueue(enc.encode(c));
      }
      controller.close();
    },
  });
}

describe("useCloudStream & parseSseBlock", () => {
  it("parses multi-line SSE frames cleanly", () => {
    const parsed = parseSseBlock('id: 42\nevent: resync\ndata: {"ok":true}');
    expect(parsed).toEqual({ id: "42", event: "resync", data: '{"ok":true}' });
  });

  it("injects Authorization Bearer header (never in URL), handles multi-chunk frames, event: resync, 401 refresh, and Last-Event-ID", async () => {
    let jwt = "expired_tok";
    let resyncCalls = 0;
    let connectAttempt = 0;
    const seenUrls: string[] = [];
    const seenAuths: string[] = [];
    const seenLastIds: Array<string | null> = [];
    const events: CloudStreamEvent[] = [];
    const controller = new AbortController();

    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      seenUrls.push(url);
      if (url.endsWith("/api/neon-auth/token")) {
        return new Response(JSON.stringify({ token: "fresh_tok" }), { status: 200 });
      }
      const hdrs = new Headers(init?.headers);
      seenAuths.push(hdrs.get("Authorization") ?? "");
      seenLastIds.push(hdrs.get("Last-Event-ID"));

      if (hdrs.get("Authorization") === "Bearer expired_tok") {
        return new Response(JSON.stringify({ error: "UNAUTHORIZED" }), { status: 401 });
      }

      connectAttempt += 1;
      if (connectAttempt === 1) {
        return new Response(
          sseStreamFromChunks([
            'id: 7\nevent: message\ndata: {"seq_id":7,',
            '"kind":"task_started"}\n\nid: 8\nevent: resync\ndata: {}\n\n',
          ]),
          { status: 200, headers: { "content-type": "text/event-stream" } },
        );
      }
      return new Response(
        sseStreamFromChunks(['id: 9\nevent: message\ndata: {"seq_id":9,"kind":"task_completed"}\n\n']),
        { status: 200, headers: { "content-type": "text/event-stream" } },
      );
    };

    await runCloudSseLoop({
      signal: controller.signal,
      getJwt: () => jwt,
      setJwt: (next) => {
        jwt = next;
      },
      workspaceTenant: "u_org_1",
      onStatus: () => {},
      onEvent: (ev) => {
        events.push(ev);
        if (ev.seq_id === 9) controller.abort();
      },
      onResync: () => {
        resyncCalls += 1;
      },
      fetchImpl: mockFetch,
    });

    expect(resyncCalls).toBeGreaterThanOrEqual(2);
    expect(events.map((e) => e.seq_id)).toEqual([7, 9]);
    expect(seenUrls.every((u) => !u.includes("expired_tok") && !u.includes("fresh_tok"))).toBe(true);
    expect(seenAuths).toContain("Bearer expired_tok");
    expect(seenAuths).toContain("Bearer fresh_tok");
    expect(seenLastIds).toContain("8");
  });
});
