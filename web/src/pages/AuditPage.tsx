import { useQuery } from "@tanstack/react-query";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";

export function AuditPage() {
  const { data, isLoading, refetch } = useQuery({
    queryKey: ["audit-export"],
    queryFn: () => orbitApi.exportAudit(100),
  });

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <h1 className="text-2xl font-semibold text-white">Tamper-Evident Audit Export</h1>
        <button
          type="button"
          onClick={() => void refetch()}
          className="rounded-lg border border-slate-700 bg-[#151922] px-3 py-1.5 text-xs text-slate-200 hover:bg-slate-800"
        >
          Refresh Export
        </button>
      </div>

      {isLoading || !data ? (
        <div className="text-sm text-slate-400">Computing SHA-256 audit bundle...</div>
      ) : (
        <div className="space-y-4">
          <div className="rounded-xl border border-slate-800 bg-[#151922] p-4 text-xs">
            <div className="text-slate-400">SHA-256 Bundle Digest ({data.event_count} events)</div>
            <div className="mt-1 break-all font-mono text-[#38BDF8]">{data.bundle_digest}</div>
          </div>

          <div className="space-y-2">
            {data.events.map((ev) => (
              <div
                key={ev.seq_id}
                className="flex items-center justify-between rounded-lg border border-slate-800 bg-[#151922] px-3 py-2 text-xs"
              >
                <div className="flex items-center gap-2.5">
                  <span className="font-mono text-slate-500">#{ev.seq_id}</span>
                  <StatusBadge status={ev.kind} />
                </div>
                <span className="text-slate-400">{ev.ts}</span>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
