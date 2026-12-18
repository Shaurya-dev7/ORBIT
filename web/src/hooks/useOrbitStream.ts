import { useEffect, useRef, useState } from "react";
import { authHeaders, getApiBaseUrl } from "../api/client";
import type { EventItemDto } from "../api/types";

export interface StreamState {
  connected: boolean;
  events: EventItemDto[];
  lastSeqId: number;
  error: string | null;
}

export function useOrbitStream(maxEvents = 100): StreamState {
  const [connected, setConnected] = useState(false);
  const [events, setEvents] = useState<EventItemDto[]>([]);
  const [error, setError] = useState<string | null>(null);
  const lastSeqRef = useRef(0);

  useEffect(() => {
    let active = true;
    const controller = new AbortController();

    async function connect() {
      while (active) {
        try {
          const headers: Record<string, string> = { ...authHeaders() };
          if (lastSeqRef.current > 0) {
            headers["Last-Event-ID"] = String(lastSeqRef.current);
          }
          const resp = await fetch(`${getApiBaseUrl()}/v1/events/stream?poll_ms=250`, {
            headers,
            signal: controller.signal,
          });
          if (!resp.ok || !resp.body) {
            throw new Error(`SSE HTTP ${resp.status}`);
          }
          if (active) {
            setConnected(true);
            setError(null);
          }

          const reader = resp.body.getReader();
          const decoder = new TextDecoder();
          let buffer = "";

          while (active) {
            const { value, done } = await reader.read();
            if (done) break;
            buffer += decoder.decode(value, { stream: true });
            const blocks = buffer.split("\n\n");
            buffer = blocks.pop() ?? "";

            for (const block of blocks) {
              const dataLines = block
                .split("\n")
                .filter((l) => l.startsWith("data:"))
                .map((l) => l.slice(5).trim());
              if (dataLines.length === 0) continue;
              try {
                const ev = JSON.parse(dataLines.join("\n")) as EventItemDto;
                if (ev.seq_id > lastSeqRef.current) {
                  lastSeqRef.current = ev.seq_id;
                }
                if (active) {
                  setEvents((prev) => [ev, ...prev].slice(0, maxEvents));
                }
              } catch {
                // Ignore malformed keepalive/comment frames
              }
            }
          }
        } catch (err) {
          if (!active) break;
          setConnected(false);
          setError(err instanceof Error ? err.message : "SSE disconnected");
          await new Promise((r) => setTimeout(r, 1500));
        }
      }
    }

    void connect();
    return () => {
      active = false;
      controller.abort();
    };
  }, [maxEvents]);

  return { connected, events, lastSeqId: lastSeqRef.current, error };
}
