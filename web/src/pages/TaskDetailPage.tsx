import { Link, useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";

export function TaskDetailPage() {
  const { taskId = "" } = useParams();

  const taskQ = useQuery({
    queryKey: ["task", taskId],
    queryFn: () => orbitApi.getTask(taskId),
    enabled: Boolean(taskId),
  });
  const eventsQ = useQuery({
    queryKey: ["task-events", taskId],
    queryFn: () => orbitApi.getExecutionEvents(taskId),
    enabled: Boolean(taskId),
  });
  const effectsQ = useQuery({
    queryKey: ["task-effects", taskId],
    queryFn: () => orbitApi.getExecutionEffects(taskId),
    enabled: Boolean(taskId),
  });

  if (taskQ.isLoading) {
    return <div className="text-sm text-slate-400">Loading execution trace...</div>;
  }
  if (!taskQ.data) {
    return <div className="text-sm text-rose-300">Task not found.</div>;
  }

  const task = taskQ.data;
  return (
    <div className="space-y-6">
      <div className="flex items-center justify-between">
        <div>
          <Link to="/tasks" className="text-xs text-[#38BDF8] hover:underline">
            ← Back to Tasks
          </Link>
          <h1 className="mt-1 font-mono text-xl font-semibold text-white">{task.task_id}</h1>
        </div>
        <StatusBadge status={task.state} />
      </div>

      <div className="grid gap-4 md:grid-cols-2">
        <div className="rounded-xl border border-slate-800 bg-[#151922] p-4">
          <h2 className="mb-3 text-sm font-semibold text-white">Event Timeline</h2>
          <div className="space-y-2">
            {(eventsQ.data?.events ?? []).map((ev) => (
              <div
                key={ev.seq_id}
                className="rounded-lg border border-slate-800 bg-[#0B0D12] p-2.5 text-xs"
              >
                <div className="flex items-center justify-between">
                  <StatusBadge status={ev.kind} />
                  <span className="font-mono text-slate-500">seq #{ev.seq_id}</span>
                </div>
                <pre className="mt-2 overflow-x-auto text-[11px] text-slate-300">
                  {JSON.stringify(ev.detail, null, 2)}
                </pre>
              </div>
            ))}
          </div>
        </div>

        <div className="rounded-xl border border-slate-800 bg-[#151922] p-4">
          <h2 className="mb-3 text-sm font-semibold text-white">Side-Effect Ledger</h2>
          <div className="space-y-2">
            {(effectsQ.data?.effects ?? []).map((eff) => (
              <div
                key={eff.effect_id}
                className="rounded-lg border border-slate-800 bg-[#0B0D12] p-2.5 text-xs"
              >
                <div className="flex items-center justify-between">
                  <span className="font-mono text-slate-200">{eff.effect_id}</span>
                  <StatusBadge status={eff.status} />
                </div>
                <div className="mt-1 text-slate-400">
                  Epoch {eff.attempt_epoch} · Key {eff.idempotency_key}
                </div>
              </div>
            ))}
            {(effectsQ.data?.effects ?? []).length === 0 && (
              <div className="text-xs text-slate-500">No external side effects recorded.</div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
