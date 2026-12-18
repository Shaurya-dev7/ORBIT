import { useQuery } from "@tanstack/react-query";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";
import { useOrbitStream } from "../hooks/useOrbitStream";

function formatUsd(nanoUsd: number): string {
  return `$${(nanoUsd / 1_000_000_000).toFixed(4)}`;
}

export function OverviewPage() {
  const { data, isLoading, error } = useQuery({
    queryKey: ["dashboard-summary"],
    queryFn: orbitApi.dashboardSummary,
    refetchInterval: 5000,
  });
  const stream = useOrbitStream(50);

  if (isLoading) {
    return <div className="text-sm text-slate-400">Loading ORBIT kernel telemetry...</div>;
  }
  if (error || !data) {
    return (
      <div className="rounded-lg border border-rose-500/30 bg-rose-500/10 p-4 text-sm text-rose-300">
        Failed to load dashboard summary: {error instanceof Error ? error.message : "unknown error"}
      </div>
    );
  }

  const events = stream.events.length > 0 ? stream.events : data.recent_events;

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-2xl font-semibold text-white">Kernel Overview</h1>
          <p className="text-sm text-slate-400">
            Tenant <span className="font-mono text-[#38BDF8]">{data.tenant_id}</span> · Auth{" "}
            <span className="font-mono text-slate-200">{data.auth_mode}</span>
          </p>
        </div>
        <div className="flex items-center gap-2 rounded-full border border-slate-800 bg-[#151922] px-3 py-1 text-xs">
          <span
            className={`h-2 w-2 rounded-full ${
              stream.connected ? "bg-emerald-400" : "bg-amber-400"
            }`}
          />
          <span>{stream.connected ? "SSE Live" : "SSE Reconnecting"}</span>
        </div>
      </div>

      <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
        <div className="rounded-xl border border-slate-800 bg-[#151922] p-4">
          <div className="text-xs text-slate-400">Active / Queued / Paused</div>
          <div className="mt-1 text-2xl font-semibold text-white">
            {data.active_tasks_count} / {data.queued_tasks_count} / {data.paused_tasks_count}
          </div>
          <div className="mt-1 text-xs text-slate-500">
            Completed {data.completed_tasks_count} · Failed {data.failed_tasks_count}
          </div>
        </div>

        <div className="rounded-xl border border-slate-800 bg-[#151922] p-4">
          <div className="text-xs text-slate-400">Measured Spend</div>
          <div className="mt-1 text-2xl font-semibold text-[#38BDF8]">
            {formatUsd(data.metrics.measured_cost_nano_usd)}
          </div>
          <div className="mt-1 text-xs text-emerald-400">
            Replay Saved {formatUsd(data.metrics.replay_avoided_cost_nano_usd)}
          </div>
        </div>

        <div className="rounded-xl border border-slate-800 bg-[#151922] p-4">
          <div className="text-xs text-slate-400">Workers Online</div>
          <div className="mt-1 text-2xl font-semibold text-white">{data.workers_online}</div>
          <div className="mt-1 text-xs text-slate-500">
            Remote {data.workers_remote} · Draining {data.workers_draining}
          </div>
        </div>

        <div className="rounded-xl border border-slate-800 bg-[#151922] p-4">
          <div className="text-xs text-slate-400">Pending Approvals</div>
          <div className="mt-1 text-2xl font-semibold text-[#8B5CF6]">
            {data.pending_approvals_count}
          </div>
          <div className="mt-1 text-xs text-slate-500">
            INV-05 effects, plans & quarantined tools
          </div>
        </div>
      </div>

      <div className="rounded-xl border border-slate-800 bg-[#151922] p-4 text-xs text-slate-300">
        <span className="font-semibold text-white">Runtime:</span> v{data.health.version} ·{" "}
        <span>Storage {data.health.storage?.backend ?? "sqlite"} ({data.health.sqlite_version})</span> ·{" "}
        <span>Artifacts {data.health.storage?.artifact_backend ?? "local"}</span> ·{" "}
        <span>gRPC {data.health.grpc_enabled ? "enabled" : "off"}</span> ·{" "}
        <span>Wasm {data.health.wasm_sandbox_enabled ? "ready" : "off"}</span>
      </div>

      <div className="rounded-xl border border-slate-800 bg-[#151922] p-4">
        <h2 className="mb-3 text-sm font-semibold text-white">Live Event Journal</h2>
        {events.length === 0 ? (
          <div className="text-xs text-slate-500">No events recorded for this tenant yet.</div>
        ) : (
          <div className="space-y-2">
            {events.slice(0, 20).map((ev) => (
              <div
                key={ev.seq_id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-slate-800/80 bg-[#0B0D12] px-3 py-2 text-xs"
              >
                <div className="flex items-center gap-2.5">
                  <span className="font-mono text-slate-500">#{ev.seq_id}</span>
                  <StatusBadge status={ev.kind} />
                  {ev.task_id && <span className="font-mono text-slate-400">{ev.task_id.slice(0, 8)}</span>}
                </div>
                <span className="text-slate-500">{ev.ts}</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
