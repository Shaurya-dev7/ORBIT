import { useState } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";

const STATUS_OPTIONS = ["", "queued", "running", "paused", "completed", "failed", "cancelled"];

export function TasksPage() {
  const [statusFilter, setStatusFilter] = useState("");
  const qc = useQueryClient();

  const { data, isLoading } = useQuery({
    queryKey: ["tasks", statusFilter],
    queryFn: () => orbitApi.listTasks(statusFilter || undefined),
    refetchInterval: 4000,
  });

  const cancelMut = useMutation({
    mutationFn: (taskId: string) => orbitApi.cancelTask(taskId, "cancelled from ORBIT Ops UI"),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["tasks"] }),
  });

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <h1 className="text-2xl font-semibold text-white">Tasks & Executions</h1>
        <select
          aria-label="Filter tasks by status"
          value={statusFilter}
          onChange={(e) => setStatusFilter(e.target.value)}
          className="rounded-lg border border-slate-700 bg-[#151922] px-3 py-1.5 text-sm text-slate-200"
        >
          {STATUS_OPTIONS.map((s) => (
            <option key={s || "all"} value={s}>
              {s ? s : "All statuses"}
            </option>
          ))}
        </select>
      </div>

      {isLoading ? (
        <div className="text-sm text-slate-400">Loading tasks...</div>
      ) : (
        <div className="overflow-x-auto rounded-xl border border-slate-800 bg-[#151922]">
          <table className="w-full text-left text-sm">
            <thead className="border-b border-slate-800 text-xs uppercase text-slate-400">
              <tr>
                <th className="px-4 py-3">Task ID</th>
                <th className="px-4 py-3">State</th>
                <th className="px-4 py-3">Priority</th>
                <th className="px-4 py-3">Epoch</th>
                <th className="px-4 py-3">Mode</th>
                <th className="px-4 py-3 text-right">Action</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-slate-800/70">
              {(data?.tasks ?? []).map((t) => (
                <tr key={t.task_id} className="hover:bg-slate-800/30">
                  <td className="px-4 py-3 font-mono text-xs text-[#38BDF8]">
                    <Link to={`/tasks/${t.task_id}`} className="hover:underline">
                      {t.task_id}
                    </Link>
                  </td>
                  <td className="px-4 py-3">
                    <StatusBadge status={t.state} />
                  </td>
                  <td className="px-4 py-3 text-slate-300">{t.priority}</td>
                  <td className="px-4 py-3 font-mono text-slate-300">{t.attempt_epoch}</td>
                  <td className="px-4 py-3 text-slate-400">{t.execution_mode}</td>
                  <td className="px-4 py-3 text-right">
                    {!["completed", "failed", "cancelled"].includes(t.state) && (
                      <button
                        type="button"
                        onClick={() => cancelMut.mutate(t.task_id)}
                        className="rounded border border-rose-500/40 px-2.5 py-1 text-xs text-rose-300 hover:bg-rose-500/15"
                      >
                        Cancel
                      </button>
                    )}
                  </td>
                </tr>
              ))}
              {(data?.tasks ?? []).length === 0 && (
                <tr>
                  <td colSpan={6} className="px-4 py-6 text-center text-xs text-slate-500">
                    No tasks found.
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
