import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";

export function WorkersPage() {
  const qc = useQueryClient();
  const { data, isLoading } = useQuery({
    queryKey: ["workers"],
    queryFn: orbitApi.listWorkers,
    refetchInterval: 4000,
  });

  const drainMut = useMutation({
    mutationFn: ({ id, draining }: { id: string; draining: boolean }) =>
      orbitApi.drainWorker(id, draining),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["workers"] }),
  });

  return (
    <div className="space-y-4">
      <h1 className="text-2xl font-semibold text-white">Workers & Sandboxes</h1>
      {isLoading ? (
        <div className="text-sm text-slate-400">Loading workers...</div>
      ) : (
        <div className="overflow-x-auto rounded-xl border border-slate-800 bg-[#151922]">
          <table className="w-full text-left text-sm">
            <thead className="border-b border-slate-800 text-xs uppercase text-slate-400">
              <tr>
                <th className="px-4 py-3">Worker ID</th>
                <th className="px-4 py-3">Runtime</th>
                <th className="px-4 py-3">Status</th>
                <th className="px-4 py-3">Slots</th>
                <th className="px-4 py-3">Tags</th>
                <th className="px-4 py-3 text-right">Drain</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-slate-800/70">
              {(data?.workers ?? []).map((w) => (
                <tr key={w.worker_id}>
                  <td className="px-4 py-3 font-mono text-xs text-slate-200">{w.worker_id}</td>
                  <td className="px-4 py-3 text-slate-300">
                    {w.runtime} {w.is_remote ? "(remote)" : "(local)"}
                  </td>
                  <td className="px-4 py-3">
                    <StatusBadge status={w.draining ? "draining" : w.status} />
                  </td>
                  <td className="px-4 py-3 font-mono text-slate-300">
                    {w.active_tasks} / {w.max_concurrency}
                  </td>
                  <td className="px-4 py-3 text-xs text-slate-400">
                    {w.capabilities_tags.join(", ") || "—"}
                  </td>
                  <td className="px-4 py-3 text-right">
                    <button
                      type="button"
                      onClick={() => drainMut.mutate({ id: w.worker_id, draining: !w.draining })}
                      className="rounded border border-slate-700 px-2.5 py-1 text-xs text-slate-200 hover:bg-slate-800"
                    >
                      {w.draining ? "Resume" : "Drain"}
                    </button>
                  </td>
                </tr>
              ))}
              {(data?.workers ?? []).length === 0 && (
                <tr>
                  <td colSpan={6} className="px-4 py-6 text-center text-xs text-slate-500">
                    No workers registered.
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
