import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Cpu } from "lucide-react";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";
import { formatTimestamp, shortId } from "../lib/format";

export default function WorkersPage() {
  const queryClient = useQueryClient();

  const workersQuery = useQuery({
    queryKey: ["workers"],
    queryFn: orbitApi.listWorkers,
    refetchInterval: 3000,
  });

  const drainMutation = useMutation({
    mutationFn: ({ workerId, draining }: { workerId: string; draining: boolean }) =>
      orbitApi.drainWorker(workerId, draining),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["workers"] }),
  });

  const workers = workersQuery.data?.workers ?? [];

  return (
    <div className="space-y-6">
      <div>
        <h1 className="text-lg font-semibold text-white">Workers & Fleet</h1>
        <p className="mt-0.5 text-xs text-[#94A3B8]">
          Warm local OS-process pools and remote gRPC/mTLS worker nodes with live concurrency saturation.
        </p>
      </div>

      <div className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
        {workers.map((w) => {
          const utilPct =
            w.max_concurrency > 0
              ? Math.min(100, (w.active_tasks / w.max_concurrency) * 100)
              : 0;
          return (
            <div
              key={w.worker_id}
              className="rounded-xl border border-[#1F2633] bg-[#11151E] p-4"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Cpu className="h-4 w-4 text-[#60A5FA]" />
                  <div>
                    <h3 className="font-mono text-xs font-semibold text-white">
                      {shortId(w.worker_id, 14)}
                    </h3>
                    <p className="font-mono text-[11px] text-[#64748B]">
                      {w.runtime} · {w.is_remote ? "remote gRPC" : "local IPC"}
                    </p>
                  </div>
                </div>
                <StatusBadge status={w.draining ? "draining" : w.status} />
              </div>

              <div className="mt-4 space-y-1.5">
                <div className="flex justify-between font-mono text-[11px] text-[#94A3B8] tabular-nums">
                  <span>Concurrency</span>
                  <span>
                    {w.active_tasks}/{w.max_concurrency} slots
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-[#161B26]">
                  <div
                    style={{ width: `${utilPct}%` }}
                    className="h-full rounded-full bg-[#3B82F6]"
                  />
                </div>
              </div>

              <div className="mt-3 flex flex-wrap gap-1.5">
                {w.capabilities_tags.map((tag) => (
                  <span
                    key={tag}
                    className="rounded border border-[#1F2633] bg-[#0D1017] px-2 py-0.5 font-mono text-[10px] text-[#94A3B8]"
                  >
                    {tag}
                  </span>
                ))}
              </div>

              <div className="mt-4 flex items-center justify-between border-t border-[#1F2633] pt-3">
                <span className="font-mono text-[11px] text-[#64748B] tabular-nums">
                  HB {formatTimestamp(w.last_heartbeat_at)}
                </span>
                <button
                  type="button"
                  onClick={() =>
                    drainMutation.mutate({
                      workerId: w.worker_id,
                      draining: !w.draining,
                    })
                  }
                  disabled={drainMutation.isPending}
                  className="rounded-md border border-[#1F2633] bg-[#161B26] px-2.5 py-1 text-xs text-[#F1F5F9] hover:border-[#3B82F6]"
                >
                  {w.draining ? "Resume" : "Drain"}
                </button>
              </div>
            </div>
          );
        })}
        {workers.length === 0 && (
          <div className="rounded-xl border border-dashed border-[#1F2633] p-8 text-center text-xs text-[#64748B] md:col-span-2 xl:col-span-3">
            No active workers connected right now. Warm workers spawn automatically on task dispatch.
          </div>
        )}
      </div>
    </div>
  );
}
