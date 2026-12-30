import { useEffect, useRef, useState } from "react";
import { fetchJwtFromTokenEndpoint } from "./neonAuth";

export type CloudStreamStatus =
  | "connected"
  | "reconnecting"
  | "unauthorized"
  | "disconnected";

export interface CloudStreamEvent {
  seq_id?: number;
  kind?: string;
  task_id?: string;
  workflow_id?: string;
  ts?: string;
  payload?: unknown;
  [key: string]: unknown;
}

export interface ParsedSseFrame {
  id: string | null;
  event: string;
  data: string;
}

export function parseSseBlock(rawBlock: string): ParsedSseFrame | null {
  const lines = rawBlock.split(/\r?\n/);
  let id: string | null = null;
  let event = "message";
  const dataLines: string[] = [];

  for (const line of lines) {
    if (line.length === 0 || line.startsWith(":")) continue;
    const colonIdx = line.indexOf(":");
    const field = colonIdx === -1 ? line : line.slice(0, colonIdx);
    let value = colonIdx === -1 ? "" : line.slice(colonIdx + 1);
    if (value.startsWith(" ")) value = value.slice(1);
    if (field === "id") id = value;
    else if (field === "event") event = value || "message";
    else if (field === "data") dataLines.push(value);
  }

  if (dataLines.length === 0 && id === null) return null;
  return { id, event, data: dataLines.join("\n") };
}

function computeBackoffMs(attempt: number): number {
  const base = Math.min(15_000, 1000 * 2 ** Math.min(attempt, 4));
  return base + Math.floor(Math.random() * 250);
}

export interface UseCloudStreamOptions {
  enabled: boolean;
  getJwt: () => string;
  setJwt: (next: string) => void;
  getDevEmail?: () => string;
  workspaceTenant?: string;
  neonAuthBaseUrl?: string;
  onResync?: () => void;
  maxEvents?: number;
  fetchImpl?: typeof fetch;
}

export interface ConnectCloudSseOptions {
  signal: AbortSignal;
  getJwt: () => string;
  setJwt: (next: string) => void;
  getDevEmail?: () => string;
  workspaceTenant?: string;
  neonAuthBaseUrl?: string;
  onStatus: (status: CloudStreamStatus) => void;
  onEvent: (ev: CloudStreamEvent) => void;
  onResync?: () => void;
  fetchImpl?: typeof fetch;
}

export async function runCloudSseLoop(opts: ConnectCloudSseOptions): Promise<void> {
  const {
    signal,
    getJwt,
    setJwt,
    getDevEmail,
    workspaceTenant,
    neonAuthBaseUrl = "/api/neon-auth",
    onStatus,
    onEvent,
    onResync,
    fetchImpl,
  } = opts;
  const fetchFn = fetchImpl ?? fetch;
  let lastSeq = 0;
  let attempt = 0;
  let refreshedOn401 = false;

  async function refreshJwtOnce(): Promise<string | null> {
    if (fetchImpl) {
      try {
        const r = await fetchImpl(`${neonAuthBaseUrl.replace(/\/+$/, "")}/token`, {
          credentials: "include",
        });
        if (r.ok) {
          const d = (await r.json().catch(() => ({}))) as { token?: string };
          return d.token || null;
        }
      } catch {
        return null;
      }
      return null;
    }
    return fetchJwtFromTokenEndpoint(neonAuthBaseUrl);
  }

  while (!signal.aborted) {
    try {
      const headers: Record<string, string> = {
        Accept: "text/event-stream",
      };
      const jwt = getJwt();
      const devEmail = getDevEmail?.();
      if (jwt) headers["Authorization"] = `Bearer ${jwt}`;
      else if (devEmail) headers["x-orbit-dev-user"] = devEmail;
      if (workspaceTenant) headers["X-Orbit-Workspace-Tenant"] = workspaceTenant;
      if (lastSeq > 0) {
        headers["Last-Event-ID"] = String(lastSeq);
      }

      const resp = await fetchFn("/api/cloud/events/stream?poll_ms=250", {
        headers,
        signal,
      });

      if (resp.status === 401 && !refreshedOn401 && !devEmail) {
        refreshedOn401 = true;
        const nextJwt = await refreshJwtOnce();
        if (nextJwt && !signal.aborted) {
          setJwt(nextJwt);
          continue;
        }
      }

      if (resp.status === 401 || resp.status === 403) {
        if (!signal.aborted) onStatus("unauthorized");
        return;
      }

      if (!resp.ok || !resp.body) {
        throw new Error(`SSE HTTP ${resp.status}`);
      }

      attempt = 0;
      refreshedOn401 = false;
      if (!signal.aborted) onStatus("connected");

      const reader = resp.body.getReader();
      const decoder = new TextDecoder();
      let buffer = "";
      let resyncTimer: ReturnType<typeof setTimeout> | null = null;
      let lastResyncAt = 0;
      const RESYNC_DEBOUNCE_MS = 350;
      const scheduleResync = () => {
        if (!onResync || signal.aborted) return;
        const now = Date.now();
        if (now - lastResyncAt >= RESYNC_DEBOUNCE_MS && resyncTimer === null) {
          lastResyncAt = now;
          onResync();
          return;
        }
        if (resyncTimer !== null) return;
        resyncTimer = setTimeout(() => {
          resyncTimer = null;
          if (!signal.aborted) {
            lastResyncAt = Date.now();
            onResync();
          }
        }, RESYNC_DEBOUNCE_MS);
      };

      const sleepAbortable = (ms: number) =>
        new Promise<void>((resolve) => {
          if (signal.aborted) return resolve();
          const id = setTimeout(resolve, ms);
          signal.addEventListener(
            "abort",
            () => {
              clearTimeout(id);
              resolve();
            },
            { once: true },
          );
        });

      try {
        while (!signal.aborted) {
          const { value, done } = await reader.read();
          if (done) break;
          buffer += decoder.decode(value, { stream: true });

          const sepRegex = /\r?\n\r?\n/;
          let match: RegExpExecArray | null;
          while ((match = sepRegex.exec(buffer)) !== null) {
            const rawBlock = buffer.slice(0, match.index);
            buffer = buffer.slice(match.index + match[0].length);
            const frame = parseSseBlock(rawBlock);
            if (!frame) continue;

            if (frame.id !== null) {
              const parsedId = Number.parseInt(frame.id, 10);
              if (Number.isFinite(parsedId) && parsedId > lastSeq) {
                lastSeq = parsedId;
              }
            }

            if (frame.event === "resync") {
              if (resyncTimer !== null) {
                clearTimeout(resyncTimer);
                resyncTimer = null;
              }
              if (!signal.aborted && onResync) {
                lastResyncAt = Date.now();
                onResync();
              }
              continue;
            }

            if (frame.data.length === 0) continue;
            try {
              const ev = JSON.parse(frame.data) as CloudStreamEvent;
              if (typeof ev.seq_id === "number" && ev.seq_id > lastSeq) {
                lastSeq = ev.seq_id;
              }
              if (!signal.aborted) {
                onEvent(ev);
                scheduleResync();
              }
            } catch {
              // Ignore keepalive frames
            }
          }
        }
      } finally {
        if (resyncTimer !== null) {
          clearTimeout(resyncTimer);
          resyncTimer = null;
        }
        await reader.cancel().catch(() => undefined);
        reader.releaseLock();
      }

      if (!signal.aborted) {
        onStatus("reconnecting");
        await sleepAbortable(computeBackoffMs(attempt++));
      }
    } catch {
      if (signal.aborted) break;
      onStatus("reconnecting");
      await new Promise<void>((resolve) => {
        if (signal.aborted) return resolve();
        const id = setTimeout(resolve, computeBackoffMs(attempt++));
        signal.addEventListener(
          "abort",
          () => {
            clearTimeout(id);
            resolve();
          },
          { once: true },
        );
      });
    }
  }
}

export function useCloudStream({
  enabled,
  getJwt,
  setJwt,
  getDevEmail,
  workspaceTenant,
  neonAuthBaseUrl = "/api/neon-auth",
  onResync,
  maxEvents = 60,
  fetchImpl,
}: UseCloudStreamOptions) {
  const [status, setStatus] = useState<CloudStreamStatus>(
    enabled ? "reconnecting" : "disconnected",
  );
  const [recentEvents, setRecentEvents] = useState<CloudStreamEvent[]>([]);
  const onResyncRef = useRef(onResync);
  onResyncRef.current = onResync;
  const getJwtRef = useRef(getJwt);
  getJwtRef.current = getJwt;
  const setJwtRef = useRef(setJwt);
  setJwtRef.current = setJwt;
  const getDevEmailRef = useRef(getDevEmail);
  getDevEmailRef.current = getDevEmail;

  useEffect(() => {
    if (!enabled) {
      setStatus("disconnected");
      return;
    }

    const controller = new AbortController();
    void runCloudSseLoop({
      signal: controller.signal,
      getJwt: () => getJwtRef.current(),
      setJwt: (next) => setJwtRef.current(next),
      getDevEmail: () => getDevEmailRef.current?.() ?? "",
      workspaceTenant,
      neonAuthBaseUrl,
      onStatus: setStatus,
      onEvent: (ev) => setRecentEvents((prev) => [ev, ...prev].slice(0, maxEvents)),
      onResync: () => onResyncRef.current?.(),
      fetchImpl,
    });

    return () => {
      controller.abort();
      setStatus("disconnected");
    };
  }, [enabled, workspaceTenant, neonAuthBaseUrl, maxEvents, fetchImpl]);

  return { status, recentEvents };
}
