import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { authHeaders, getApiBaseUrl } from "../api/client";
import type { EventItemDto } from "../api/types";

export type StreamStatus =
  | "connected"
  | "reconnecting"
  | "unauthorized"
  | "disconnected";

export interface StreamState {
  status: StreamStatus;
  connected: boolean;
  events: EventItemDto[];
  lastSeqId: number;
  error: string | null;
}

const RESYNC_QUERY_KEYS = [
  "dashboardSummary",
  "workflows",
  "tasks",
  "pendingApprovals",
  "providers",
  "analytics",
  "workspaces",
  "workspaceFiles",
  "workspaceLeases",
  "receipts",
  "recoveryExecutions",
  "workerCards",
  "autonomyPromotions",
  "cardAutonomy",
  "cardSchedules",
  "gatekeeperTokens",
] as const;

const F1_SSE_EVENT_KINDS = new Set([
  "workspace_commit_applied",
  "workspace_commit_conflicted",
  "workspace_reservation_granted",
  "task_quarantined",
  "task_quarantine_cleared",
  "receipt_signed",
  "workspace_revert_applied",
  "workspace_revert_blocked",
  "saga_compensation_executed",
  "workspace_hybrid_fork_created",
  "worker_card_registered",
  "worker_card_revoked",
  "worker_card_compiled_to_task",
  "verifier_attestation_recorded",
  "gatekeeper_release_granted",
  "gatekeeper_release_denied",
  "gatekeeper_release_consumed",
  "trust_tier_promotion_requested",
  "trust_tier_promoted",
  "trust_tier_auto_demoted",
  "autonomy_drift_detected",
  "card_schedule_created",
  "card_schedule_dispatched",
  "card_schedule_blocked",
  "scheduled_audit_probe_triggered",
]);

interface ParsedSseFrame {
  id: string | null;
  event: string;
  data: string;
}

function parseSseBlock(rawBlock: string): ParsedSseFrame | null {
  const lines = rawBlock.split(/\r?\n/);
  let id: string | null = null;
  let event = "message";
  const dataLines: string[] = [];

  for (const line of lines) {
    if (line.length === 0 || line.startsWith(":")) {
      continue;
    }
    const colonIdx = line.indexOf(":");
    const field = colonIdx === -1 ? line : line.slice(0, colonIdx);
    let value = colonIdx === -1 ? "" : line.slice(colonIdx + 1);
    if (value.startsWith(" ")) {
      value = value.slice(1);
    }

    if (field === "id") {
      id = value;
    } else if (field === "event") {
      event = value || "message";
    } else if (field === "data") {
      dataLines.push(value);
    }
  }

  if (dataLines.length === 0 && id === null) {
    return null;
  }

  return {
    id,
    event,
    data: dataLines.join("\n"),
  };
}

function computeBackoffMs(attempt: number): number {
  const base = Math.min(15_000, 1000 * 2 ** Math.min(attempt, 4));
  const jitter = Math.floor(Math.random() * 250);
  return base + jitter;
}

export function useOrbitStream(maxEvents = 100): StreamState {
  const queryClient = useQueryClient();
  const [status, setStatus] = useState<StreamStatus>("reconnecting");
  const [events, setEvents] = useState<EventItemDto[]>([]);
  const [lastSeqId, setLastSeqId] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [authGeneration, setAuthGeneration] = useState(0);
  const lastSeqRef = useRef(0);

  useEffect(() => {
    const onAuthChange = () => {
      setAuthGeneration((g) => g + 1);
    };
    window.addEventListener("orbit-auth-changed", onAuthChange);
    window.addEventListener("storage", onAuthChange);
    return () => {
      window.removeEventListener("orbit-auth-changed", onAuthChange);
      window.removeEventListener("storage", onAuthChange);
    };
  }, []);

  useEffect(() => {
    let active = true;
    const controller = new AbortController();

    async function invalidateResync() {
      await Promise.all(
        RESYNC_QUERY_KEYS.map((key) =>
          queryClient.invalidateQueries({ queryKey: [key] }),
        ),
      );
    }

    async function connect() {
      let attempt = 0;

      while (active && !controller.signal.aborted) {
        try {
          const headers: Record<string, string> = {
            Accept: "text/event-stream",
            ...authHeaders(),
          };
          if (lastSeqRef.current > 0) {
            headers["Last-Event-ID"] = String(lastSeqRef.current);
          }

          const resp = await fetch(`${getApiBaseUrl()}/v1/events/stream?poll_ms=250`, {
            headers,
            signal: controller.signal,
          });

          if (resp.status === 401 || resp.status === 403) {
            if (active) {
              setStatus("unauthorized");
              setError(`SSE HTTP ${resp.status}`);
            }
            return;
          }

          if (!resp.ok || !resp.body) {
            throw new Error(`SSE HTTP ${resp.status}`);
          }

          attempt = 0;
          if (active) {
            setStatus("connected");
            setError(null);
          }

          const reader = resp.body.getReader();
          const decoder = new TextDecoder();
          let buffer = "";

          try {
            while (active && !controller.signal.aborted) {
              const { value, done } = await reader.read();
              if (done) break;
              buffer += decoder.decode(value, { stream: true });

              let sepMatch: RegExpExecArray | null;
              const sepRegex = /\r?\n\r?\n/;
              while ((sepMatch = sepRegex.exec(buffer)) !== null) {
                const rawBlock = buffer.slice(0, sepMatch.index);
                buffer = buffer.slice(sepMatch.index + sepMatch[0].length);
                const frame = parseSseBlock(rawBlock);
                if (!frame) continue;

                if (frame.id !== null) {
                  const parsedId = Number.parseInt(frame.id, 10);
                  if (Number.isFinite(parsedId) && parsedId > lastSeqRef.current) {
                    lastSeqRef.current = parsedId;
                    if (active) setLastSeqId(parsedId);
                  }
                }

                if (frame.event === "resync") {
                  if (active) {
                    void invalidateResync();
                  }
                  continue;
                }

                if (frame.event === "provider_health_changed") {
                  if (active) {
                    void queryClient.invalidateQueries({ queryKey: ["providers"] });
                  }
                }

                if (frame.data.length === 0) continue;
                try {
                  const ev = JSON.parse(frame.data) as EventItemDto;
                  if (typeof ev.seq_id === "number" && ev.seq_id > lastSeqRef.current) {
                    lastSeqRef.current = ev.seq_id;
                    if (active) setLastSeqId(ev.seq_id);
                  }
                  if (active && typeof ev.seq_id === "number") {
                    setEvents((prev) => [ev, ...prev].slice(0, maxEvents));
                    if (
                      typeof ev.kind === "string" &&
                      F1_SSE_EVENT_KINDS.has(ev.kind)
                    ) {
                      void queryClient.invalidateQueries({ queryKey: ["workspaces"] });
                      void queryClient.invalidateQueries({ queryKey: ["workspaceFiles"] });
                      void queryClient.invalidateQueries({ queryKey: ["workspaceLeases"] });
                      void queryClient.invalidateQueries({ queryKey: ["receipts"] });
                      void queryClient.invalidateQueries({ queryKey: ["recoveryExecutions"] });
                      void queryClient.invalidateQueries({ queryKey: ["tasks"] });
                      void queryClient.invalidateQueries({ queryKey: ["task"] });
                    }
                  }
                } catch {
                  // Ignore non-JSON keepalive/control frames
                }
              }
            }
          } finally {
            await reader.cancel().catch(() => undefined);
            reader.releaseLock();
          }

          if (active && !controller.signal.aborted) {
            setStatus("reconnecting");
            const delay = computeBackoffMs(attempt++);
            await new Promise<void>((resolve) => {
              if (!active || controller.signal.aborted) return resolve();
              const id = setTimeout(resolve, delay);
              controller.signal.addEventListener(
                "abort",
                () => {
                  clearTimeout(id);
                  resolve();
                },
                { once: true },
              );
            });
          }
        } catch (err) {
          if (!active || controller.signal.aborted) break;
          setStatus("reconnecting");
          setError(err instanceof Error ? err.message : "SSE disconnected");
          const delay = computeBackoffMs(attempt++);
          await new Promise<void>((resolve) => {
            if (!active || controller.signal.aborted) return resolve();
            const id = setTimeout(resolve, delay);
            controller.signal.addEventListener(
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

    void connect();
    return () => {
      active = false;
      controller.abort();
      setStatus("disconnected");
    };
  }, [maxEvents, authGeneration, queryClient]);

  return {
    status,
    connected: status === "connected",
    events,
    lastSeqId,
    error,
  };
}
