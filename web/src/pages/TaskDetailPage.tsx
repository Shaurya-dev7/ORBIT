import { Link, useParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, PauseCircle, RotateCcw, XCircle } from "lucide-react";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";
import { formatTimestamp, shortId } from "../lib/format";

export default function TaskDetailPage() {
  const { taskId = "" } = useParams();
  const queryClient = useQueryClient();

  const taskQuery = useQuery({
    queryKey: ["task", taskId],
    queryFn: () => orbitApi.getTask(taskId),
    enabled: Boolean(taskId),
    refetchInterval: 2500,
  });

  const eventsQuery = useQuery({
    queryKey: ["taskEvents", taskId],
    queryFn: () => orbitApi.getExecutionEvents(taskId),
    enabled: Boolean(taskId),
    refetchInterval: 2500,
  });

  const effectsQuery = useQuery({
    queryKey: ["taskEffects", taskId],
    queryFn: () => orbitApi.getExecutionEffects(taskId),
    enabled: Boolean(taskId),
    refetchInterval: 2500,
  });

  const checkpointsQuery = useQuery({
    queryKey: ["taskCheckpoints", taskId],
    queryFn: () => orbitApi.getTaskCheckpoints(taskId),
    enabled: Boolean(taskId),
    refetchInterval: 3000,
  });

  const cancelMutation = useMutation({
    mutationFn: () => orbitApi.cancelTask(taskId, "cancelled_from_web_console"),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["task", taskId] }),
  });

  const preemptMutation = useMutation({
    mutationFn: () => orbitApi.preemptTask(taskId),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["task", taskId] }),
  });

  const replayMutation = useMutation({
    mutationFn: () => orbitApi.replayTask(taskId, "recorded_replay"),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["task", taskId] }),
  });

  const task = taskQuery.data;
  const events = eventsQuery.data?.events ?? [];
  const effects = effectsQuery.data?.effects ?? [];
  const checkpoints = checkpointsQuery.data?.checkpoints ?? [];

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div className="flex items-center gap-3">
          <Link
            to="/workflows"
            className="rounded-md border border-[#1F2633] bg-[#11151E] p-1.5 text-[#94A3B8] hover:text-white"
          >
            <ArrowLeft className="h-4 w-4" />
          </Link>
          <div>
            <div className="flex items-center gap-2.5">
              <h1 className="font-mono text-base font-semibold text-white">
                Task {shortId(taskId, 16)}
              </h1>
              {task && <StatusBadge status={task.state} />}
            </div>
            {task && (
              <p className="mt-0.5 font-mono text-xs text-[#94A3B8]">
                workflow {shortId(task.workflow_id, 12)} · epoch {task.attempt_epoch} ·{" "}
                {task.execution_mode}
              </p>
            )}
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => preemptMutation.mutate()}
            disabled={preemptMutation.isPending}
            className="inline-flex items-center gap-1.5 rounded-md border border-[#1F2633] bg-[#11151E] px-3 py-1.5 text-xs text-[#FBBF24] hover:bg-[#161B26]"
          >
            <PauseCircle className="h-3.5 w-3.5" />
            Preempt
          </button>
          <button
            type="button"
            onClick={() => replayMutation.mutate()}
            disabled={replayMutation.isPending}
            className="inline-flex items-center gap-1.5 rounded-md border border-[#1F2633] bg-[#11151E] px-3 py-1.5 text-xs text-[#60A5FA] hover:bg-[#161B26]"
          >
            <RotateCcw className="h-3.5 w-3.5" />
            Recorded Replay
          </button>
          <button
            type="button"
            onClick={() => cancelMutation.mutate()}
            disabled={cancelMutation.isPending}
            className="inline-flex items-center gap-1.5 rounded-md border border-[#F43F5E]/30 bg-[#F43F5E]/10 px-3 py-1.5 text-xs text-[#FB7185] hover:bg-[#F43F5E]/20"
          >
            <XCircle className="h-3.5 w-3.5" />
            Cancel
          </button>
        </div>
      </div>

      {/* Checkpoints + Side-Effects */}
      <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
          <h2 className="mb-3 text-sm font-semibold text-white">
            Durable Checkpoints ({checkpoints.length})
          </h2>
          <div className="space-y-2.5">
            {checkpoints.map((cp) => (
              <div
                key={cp.checkpoint_id}
                className="rounded-lg border border-[#1F2633] bg-[#0D1017] p-3 font-mono text-xs"
              >
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-[#34D399]">{cp.step_key}</span>
                  <span className="text-[#64748B] tabular-nums">
                    e{cp.attempt_epoch} · {formatTimestamp(cp.created_at)}
                  </span>
                </div>
                <pre className="mt-2 overflow-x-auto text-[11px] text-[#94A3B8]">
                  {JSON.stringify(cp.state_json, null, 2)}
                </pre>
              </div>
            ))}
            {checkpoints.length === 0 && (
              <p className="py-6 text-center text-xs text-[#64748B]">
                No checkpoints committed for this task yet.
              </p>
            )}
          </div>
        </section>

        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
          <h2 className="mb-3 text-sm font-semibold text-white">
            Side-Effect Ledger ({effects.length})
          </h2>
          <div className="space-y-2.5">
            {effects.map((ef) => (
              <div
                key={ef.effect_id}
                className="flex items-center justify-between rounded-lg border border-[#1F2633] bg-[#0D1017] p-3 font-mono text-xs"
              >
                <div>
                  <p className="text-white">{ef.idempotency_key}</p>
                  <p className="mt-0.5 text-[11px] text-[#64748B]">
                    effect {shortId(ef.effect_id, 10)} · e{ef.attempt_epoch}
                  </p>
                </div>
                <StatusBadge status={ef.status} />
              </div>
            ))}
            {effects.length === 0 && (
              <p className="py-6 text-center text-xs text-[#64748B]">
                No external side effects recorded.
              </p>
            )}
          </div>
        </section>
      </div>

      {/* Causal Events */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <h2 className="mb-3 text-sm font-semibold text-white">
          Causal Event Trace ({events.length})
        </h2>
        <div className="space-y-2 font-mono text-xs">
          {events.map((ev) => (
            <div
              key={ev.seq_id}
              className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[#1F2633] bg-[#0D1017] px-3 py-2"
            >
              <div className="flex items-center gap-3">
                <span className="text-[#64748B] tabular-nums">#{ev.seq_id}</span>
                <span className="text-[#F1F5F9]">{ev.kind}</span>
              </div>
              <span className="text-[#64748B] tabular-nums">
                {formatTimestamp(ev.ts)}
              </span>
            </div>
          ))}
          {events.length === 0 && (
            <p className="py-6 text-center font-sans text-xs text-[#64748B]">
              No events recorded for this task.
            </p>
          )}
        </div>
      </section>
    </div>
  );
}
