import { useState, type FormEvent } from "react";
import { Link, useParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowLeft,
  PauseCircle,
  RotateCcw,
  Send,
  ShieldCheck,
  ShieldOff,
  XCircle,
} from "lucide-react";
import { orbitApi } from "../api/client";
import { ReceiptInspectorDrawer } from "../components/ReceiptInspectorDrawer";
import { RecoveryReplayDrawer } from "../components/RecoveryReplayDrawer";
import { StatusBadge } from "../components/StatusBadge";
import { formatTimestamp, shortId } from "../lib/format";

const TERMINAL_STATES = new Set(["completed", "failed", "cancelled"]);

function renderEventKindBadge(kind: string, detail: Record<string, unknown>) {
  if (kind === "loop_healing_triggered") {
    const tier = typeof detail?.tier === "number" ? `T${detail.tier}` : "AUTO";
    return (
      <span className="inline-flex items-center gap-1 rounded border border-[#F59E0B]/30 bg-[#F59E0B]/10 px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide text-[#FBBF24]">
        Loop Healing · {tier}
      </span>
    );
  }
  if (kind === "loop_recovered") {
    return (
      <span className="inline-flex items-center rounded border border-[#10B981]/30 bg-[#10B981]/10 px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide text-[#34D399]">
        Loop Recovered
      </span>
    );
  }
  if (kind === "task_steered") {
    return (
      <span className="inline-flex items-center rounded border border-sky-500/30 bg-sky-500/10 px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide text-sky-300">
        Task Steered
      </span>
    );
  }
  if (kind === "provider_health_changed") {
    const prov = typeof detail?.provider_id === "string" ? detail.provider_id : "provider";
    const toState = typeof detail?.to === "string" ? detail.to : "updated";
    const isOpen = toState === "open";
    return (
      <span
        className={`inline-flex items-center rounded border px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide ${
          isOpen
            ? "border-[#F43F5E]/30 bg-[#F43F5E]/10 text-[#FB7185]"
            : "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]"
        }`}
      >
        Provider Health · {prov} → {toState}
      </span>
    );
  }
  if (kind === "context_compacted") {
    const stage = typeof detail?.stage === "string" ? detail.stage : "compacted";
    const saved = typeof detail?.tokens_saved === "number" ? detail.tokens_saved : 0;
    return (
      <span className="inline-flex items-center rounded border border-[#10B981]/30 bg-[#10B981]/10 px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide text-[#34D399] tabular-nums">
        Compacted · {stage} (-{saved} tok)
      </span>
    );
  }
  if (kind === "tools_searched") {
    const matches = typeof detail?.match_count === "number" ? detail.match_count : 0;
    return (
      <span className="inline-flex items-center rounded border border-[#3B82F6]/30 bg-[#3B82F6]/10 px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide text-[#60A5FA] tabular-nums">
        Tools Searched · {matches} hits
      </span>
    );
  }
  if (kind === "state_searched") {
    const matches = typeof detail?.result_count === "number" ? detail.result_count : 0;
    return (
      <span className="inline-flex items-center rounded border border-[#22C55E]/30 bg-[#22C55E]/10 px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide text-[#4ADE80] tabular-nums">
        State Searched · {matches} hits
      </span>
    );
  }
  if (kind === "tool_batch_executed") {
    const size = typeof detail?.batch_size === "number" ? detail.batch_size : 0;
    const ms = typeof detail?.wall_time_ms === "number" ? detail.wall_time_ms : 0;
    return (
      <span className="inline-flex items-center rounded border border-violet-500/30 bg-violet-500/10 px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide text-violet-300 tabular-nums">
        Tool Batch · {size} calls · {ms}ms
      </span>
    );
  }
  if (kind === "quarantined_extraction_completed") {
    const ok = detail?.have_enough_information !== false;
    return (
      <span className="inline-flex items-center rounded border border-cyan-500/30 bg-cyan-500/10 px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide text-cyan-300">
        Q-LLM Extract · {ok ? "Sufficient" : "Insufficient"}
      </span>
    );
  }
  if (kind === "pii_redacted") {
    const total = typeof detail?.total_redactions === "number" ? detail.total_redactions : 0;
    const dir = typeof detail?.direction === "string" ? detail.direction : "scrubbed";
    return (
      <span className="inline-flex items-center rounded border border-[#F59E0B]/30 bg-[#F59E0B]/10 px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide text-[#FBBF24] tabular-nums">
        PII Redacted · {dir} ({total})
      </span>
    );
  }
  if (kind === "tool_surface_violation") {
    const tool = typeof detail?.tool_name === "string" ? detail.tool_name : "tool";
    return (
      <span className="inline-flex items-center rounded border border-[#F43F5E]/30 bg-[#F43F5E]/10 px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide text-[#FB7185]">
        Surface Violation · {tool}
      </span>
    );
  }
  if (kind === "parameter_binding_violation") {
    const param = typeof detail?.parameter === "string" ? detail.parameter : "param";
    return (
      <span className="inline-flex items-center rounded border border-[#F43F5E]/30 bg-[#F43F5E]/10 px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide text-[#FB7185]">
        Binding Violation · {param}
      </span>
    );
  }
  return <span className="text-[#F1F5F9]">{kind}</span>;
}

export default function TaskDetailPage() {
  const { taskId = "" } = useParams();
  const queryClient = useQueryClient();
  const [steerInput, setSteerInput] = useState("");
  const [steerConfirmation, setSteerConfirmation] = useState<string | null>(null);
  const [steerError, setSteerError] = useState<string | null>(null);
  const [receiptOpen, setReceiptOpen] = useState(false);
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const [confirmReleaseQuarantine, setConfirmReleaseQuarantine] = useState(false);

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

  const steeringQuery = useQuery({
    queryKey: ["taskSteering", taskId],
    queryFn: () => orbitApi.listSteering(taskId),
    enabled: Boolean(taskId),
    refetchInterval: 2500,
  });

  const steerMutation = useMutation({
    mutationFn: (message: string) => orbitApi.steerTask(taskId, message),
    onSuccess: (res) => {
      setSteerInput("");
      setSteerError(null);
      setSteerConfirmation(`Queued directive ${shortId(res.directive_id, 8)} for next LLM turn`);
      void queryClient.invalidateQueries({ queryKey: ["taskSteering", taskId] });
      void queryClient.invalidateQueries({ queryKey: ["taskEvents", taskId] });
    },
    onError: (err) => {
      setSteerConfirmation(null);
      setSteerError(err instanceof Error ? err.message : "Failed to send directive");
    },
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

  const releaseQuarantineMutation = useMutation({
    mutationFn: () => orbitApi.clearTaskQuarantine(taskId),
    onSuccess: () => {
      setConfirmReleaseQuarantine(false);
      void queryClient.invalidateQueries({ queryKey: ["task", taskId] });
      void queryClient.invalidateQueries({ queryKey: ["taskEvents", taskId] });
    },
  });

  const receiptsQuery = useQuery({
    queryKey: ["receipts", taskId],
    queryFn: () => orbitApi.listReceipts(taskId),
    enabled: Boolean(taskId),
  });

  const workspacesQuery = useQuery({
    queryKey: ["workspaces"],
    queryFn: orbitApi.listWorkspaces,
  });

  const outcomesQuery = useQuery({
    queryKey: ["actionOutcomes", taskId],
    queryFn: () => orbitApi.listActionOutcomeEvidence(taskId),
    enabled: Boolean(taskId),
  });

  const task = taskQuery.data;
  const receipts = receiptsQuery.data?.receipts ?? [];
  const receiptWorkspaceId = receipts
    .map((r) => {
      const p = r.payload ?? r.envelope?.payload ?? {};
      return typeof p.workspace_id === "string" ? p.workspace_id : "";
    })
    .find((id) => id.length > 0);
  const defaultWorkspaceId =
    receiptWorkspaceId || workspacesQuery.data?.workspaces?.[0]?.workspace_id || "";
  const isQuarantined = task?.state.toLowerCase() === "quarantined";
  const isConflicted = task?.state.toLowerCase() === "conflicted";
  const taskActionError =
    preemptMutation.error ??
    replayMutation.error ??
    cancelMutation.error ??
    releaseQuarantineMutation.error;
  const events = eventsQuery.data?.events ?? [];
  const effects = effectsQuery.data?.effects ?? [];
  const checkpoints = checkpointsQuery.data ?? [];
  const directives = steeringQuery.data?.directives ?? [];
  const isTerminal = task ? TERMINAL_STATES.has(task.state.toLowerCase()) : false;

  const handleSteerSubmit = (e: FormEvent) => {
    e.preventDefault();
    const trimmed = steerInput.trim();
    if (!trimmed || steerMutation.isPending) return;
    steerMutation.mutate(trimmed);
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4 border-b border-[#1F2633] pb-5">
        <div className="flex items-center gap-3">
          <Link
            to="/workflows"
            aria-label="Back to workflows"
            className="flex min-h-11 min-w-11 items-center justify-center rounded-md border border-[#1F2738] bg-[#11151E] text-[#94A3B8] hover:text-white sm:min-h-9 sm:min-w-9"
          >
            <ArrowLeft className="h-4 w-4" strokeWidth={1.5} aria-hidden="true" />
          </Link>
          <div>
            <div className="flex flex-wrap items-center gap-2.5">
              <h1 className="font-mono text-base font-semibold text-white">
                Task {shortId(taskId, 16)}
              </h1>
              {task && <StatusBadge status={task.state} />}
            </div>
            {task && (
              <p className="mt-0.5 font-mono text-xs text-[#94A3B8] tabular-nums">
                {[
                  `workflow ${shortId(task.workflow_id, 12)}`,
                  `epoch ${task.attempt_epoch}`,
                  task.execution_mode?.trim(),
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </p>
            )}
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => preemptMutation.mutate()}
            disabled={preemptMutation.isPending}
            className="inline-flex min-h-11 items-center gap-1.5 rounded-md border border-[#1F2738] bg-[#11151E] px-3 py-1.5 text-xs font-medium text-[#FBBF24] hover:bg-[#161B26] disabled:opacity-50 sm:min-h-9"
          >
            <PauseCircle className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
            {preemptMutation.isPending ? "Preempting…" : "Preempt"}
          </button>
          <button
            type="button"
            onClick={() => replayMutation.mutate()}
            disabled={replayMutation.isPending}
            className="inline-flex min-h-11 items-center gap-1.5 rounded-md border border-[#1F2738] bg-[#11151E] px-3 py-1.5 text-xs font-medium text-[#60A5FA] hover:bg-[#161B26] disabled:opacity-50 sm:min-h-9"
          >
            <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
            {replayMutation.isPending ? "Replaying…" : "Recorded Replay"}
          </button>
          <button
            type="button"
            onClick={() => setReceiptOpen(true)}
            disabled={receipts.length === 0}
            className="inline-flex min-h-11 items-center gap-1.5 rounded-md border border-[#1F2738] bg-[#11151E] px-3 py-1.5 text-xs font-medium text-[#34D399] hover:bg-[#161B26] disabled:opacity-40 sm:min-h-9"
          >
            <ShieldCheck className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
            Inspect Signed Receipt
          </button>
          <button
            type="button"
            onClick={() => setRecoveryOpen(true)}
            className="inline-flex min-h-11 items-center gap-1.5 rounded-md border border-[#1F2738] bg-[#11151E] px-3 py-1.5 text-xs font-medium text-[#60A5FA] hover:bg-[#161B26] sm:min-h-9"
          >
            <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
            Scoped Recovery &amp; Replay
          </button>
          <button
            type="button"
            onClick={() => cancelMutation.mutate()}
            disabled={cancelMutation.isPending}
            className="inline-flex min-h-11 items-center gap-1.5 rounded-md border border-[#F43F5E]/35 bg-[#F43F5E]/10 px-3 py-1.5 text-xs font-medium text-[#FB7185] hover:bg-[#F43F5E]/20 disabled:opacity-50 sm:min-h-9"
          >
            <XCircle className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
            {cancelMutation.isPending ? "Cancelling…" : "Cancel"}
          </button>
        </div>
      </div>

      {taskActionError && (
        <div
          role="alert"
          className="flex items-start gap-2 rounded-md border border-[#EF4444]/40 bg-[#EF4444]/10 px-4 py-3 text-xs text-[#FCA5A5]"
        >
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" strokeWidth={1.5} aria-hidden="true" />
          <span>
            Task action failed:{" "}
            {taskActionError instanceof Error
              ? taskActionError.message
              : String(taskActionError)}
          </span>
        </div>
      )}

      {isConflicted && (
        <section
          role="status"
          className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[#F59E0B]/45 bg-[#F59E0B]/10 p-4 text-xs text-[#FCD34D]"
        >
          <div className="flex items-start gap-2.5">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-[#FBBF24]" strokeWidth={1.5} aria-hidden="true" />
            <div>
              <div className="font-semibold text-white">
                Workspace commit conflicted — OCC read-set stale
              </div>
              <p className="mt-0.5 text-[#FDE68A]">
                A concurrent task modified one or more files read by this attempt. Inspect
                conflicting siblings in Workspaces or preview a selective rollback before
                retrying.
              </p>
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Link
              to="/workspaces"
              className="inline-flex min-h-9 items-center rounded-md border border-[#F59E0B]/45 px-3 py-1.5 font-medium text-white hover:bg-[#F59E0B]/20"
            >
              View Workspaces
            </Link>
            <button
              type="button"
              onClick={() => setRecoveryOpen(true)}
              className="inline-flex min-h-9 items-center rounded-md bg-[#F59E0B] px-3 py-1.5 font-semibold text-[#0B0D12] hover:bg-[#D97706]"
            >
              Preview Recovery
            </button>
          </div>
        </section>
      )}

      {isQuarantined && (
        <section
          role="alert"
          className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[#EF4444]/50 bg-[#EF4444]/10 p-4 text-xs text-[#FCA5A5]"
        >
          <div className="flex items-start gap-2.5">
            <ShieldOff className="mt-0.5 h-4 w-4 shrink-0 text-[#F87171]" strokeWidth={1.5} aria-hidden="true" />
            <div>
              <div className="font-semibold text-white">
                Task quarantined — downstream commits &amp; DAG edges blocked
              </div>
              <p className="mt-0.5 text-[#FCA5A5]">
                Operator review is required before releasing this task from quarantine.
              </p>
            </div>
          </div>
          {confirmReleaseQuarantine ? (
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-[11px] font-medium text-white">
                Confirm release from quarantine?
              </span>
              <button
                type="button"
                onClick={() => releaseQuarantineMutation.mutate()}
                disabled={releaseQuarantineMutation.isPending}
                className="inline-flex min-h-9 items-center rounded-md bg-[#EF4444] px-3 py-1.5 font-semibold text-white hover:bg-[#DC2626] disabled:opacity-50"
              >
                {releaseQuarantineMutation.isPending ? "Releasing…" : "Confirm Release"}
              </button>
              <button
                type="button"
                onClick={() => setConfirmReleaseQuarantine(false)}
                disabled={releaseQuarantineMutation.isPending}
                className="inline-flex min-h-9 items-center rounded-md border border-[#475569] bg-[#11151E] px-3 py-1.5 font-medium text-[#CBD5E1] hover:text-white disabled:opacity-50"
              >
                Cancel
              </button>
            </div>
          ) : (
            <button
              type="button"
              onClick={() => setConfirmReleaseQuarantine(true)}
              disabled={releaseQuarantineMutation.isPending}
              className="inline-flex min-h-9 items-center rounded-md bg-[#EF4444] px-3 py-1.5 font-semibold text-white hover:bg-[#DC2626] disabled:opacity-50"
            >
              Release Quarantine
            </button>
          )}
        </section>
      )}

      <ReceiptInspectorDrawer
        open={receiptOpen}
        onClose={() => setReceiptOpen(false)}
        receipt={receipts[0] ?? null}
        outcomes={outcomesQuery.data?.evidence ?? []}
      />

      <RecoveryReplayDrawer
        open={recoveryOpen}
        onClose={() => setRecoveryOpen(false)}
        taskId={taskId}
        workspaceId={defaultWorkspaceId}
      />

      {/* Live Steer Bar */}
      {task && !isTerminal && (
        <section className="rounded-xl border border-[#1F2738] bg-[#11151E] p-4">
          <div className="mb-2.5 flex items-center justify-between">
            <h2 className="text-xs font-semibold uppercase tracking-wider text-[#94A3B8]">
              Live Steer Bar
            </h2>
            <span className="font-mono text-[11px] text-[#8A99B0] tabular-nums">
              {directives.length} directive{directives.length === 1 ? "" : "s"}
            </span>
          </div>

          <form onSubmit={handleSteerSubmit} className="flex flex-col gap-2 sm:flex-row">
            <input
              value={steerInput}
              onChange={(e) => setSteerInput(e.target.value)}
              placeholder="Inject live steering directive for next LLM turn..."
              className="flex-1 rounded-md border border-[#1F2738] bg-[#0B0D12] px-3 py-2 font-mono text-xs text-[#F1F5F9] placeholder-[#8A99B0] focus:border-[#3B82F6] focus:outline-none"
            />
            <button
              type="submit"
              disabled={!steerInput.trim() || steerMutation.isPending}
              className="inline-flex items-center justify-center gap-1.5 rounded-md bg-[#3B82F6] px-4 py-2 text-xs font-medium text-white transition-colors hover:bg-[#2563EB] disabled:opacity-50"
            >
              <Send className="h-3.5 w-3.5" strokeWidth={1.5} />
              {steerMutation.isPending ? "Sending..." : "Send Directive"}
            </button>
          </form>

          {steerConfirmation && (
            <p className="mt-2 font-mono text-[11px] text-[#34D399]">{steerConfirmation}</p>
          )}
          {steerError && (
            <p className="mt-2 font-mono text-[11px] text-[#FB7185]">{steerError}</p>
          )}

          {directives.length > 0 && (
            <div className="mt-3 space-y-1.5 border-t border-[#1F2738] pt-3">
              {directives.map((d) => {
                const isConsumed = d.status === "consumed";
                return (
                  <div
                    key={d.directive_id}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-[#1F2738] bg-[#0B0D12] px-3 py-2 font-mono text-xs"
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-2">
                      <span
                        className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold uppercase ${
                          isConsumed
                            ? "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]"
                            : "border-[#F59E0B]/30 bg-[#F59E0B]/10 text-[#FBBF24]"
                        }`}
                      >
                        {isConsumed
                          ? `consumed · e${d.consumed_attempt_epoch ?? "?"}`
                          : "pending"}
                      </span>
                      <span className="rounded border border-[#1F2738] bg-[#161B26] px-1.5 py-0.5 text-[10px] text-[#94A3B8]">
                        {d.source}
                      </span>
                      <span className="truncate text-[#F1F5F9]">{d.message}</span>
                    </div>
                    <span className="text-[11px] text-[#8A99B0] tabular-nums">
                      {formatTimestamp(d.created_at)}
                    </span>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}

      {/* Checkpoints + Side-Effects */}
      <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
        <section className="rounded-xl border border-[#1F2738] bg-[#11151E] p-5">
          <h2 className="mb-3 text-sm font-semibold text-white">
            Durable Checkpoints ({checkpoints.length})
          </h2>
          <div className="space-y-2.5">
            {checkpoints.map((cp) => {
              let formattedPayload = "";
              if (cp.payload_ref.storage === "inline") {
                try {
                  formattedPayload = JSON.stringify(JSON.parse(cp.payload_ref.body), null, 2);
                } catch {
                  formattedPayload = cp.payload_ref.body;
                }
              } else {
                formattedPayload = `blob:${cp.payload_ref.digest} (${cp.payload_ref.byte_len} bytes)`;
              }
              return (
                <div
                  key={`${cp.attempt_epoch}-${cp.step_key}-${cp.kind}`}
                  className="rounded-lg border border-[#1F2738] bg-[#0D1017] p-3 font-mono text-xs"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="font-semibold text-[#34D399]">{cp.step_key}</span>
                      <span className="rounded border border-[#1F2738] bg-[#161B26] px-1.5 py-0.5 text-[10px] text-[#94A3B8]">
                        {cp.kind}
                      </span>
                    </div>
                    <span className="text-[#8A99B0] tabular-nums">
                      e{cp.attempt_epoch} · {formatTimestamp(cp.created_at)}
                    </span>
                  </div>
                  <pre className="mt-2 overflow-x-auto text-[11px] text-[#94A3B8]">
                    {formattedPayload}
                  </pre>
                </div>
              );
            })}
            {checkpoints.length === 0 && (
              <p className="py-6 text-center text-xs text-[#8A99B0]">
                No checkpoints committed for this task yet.
              </p>
            )}
          </div>
        </section>

        <section className="rounded-xl border border-[#1F2738] bg-[#11151E] p-5">
          <h2 className="mb-3 text-sm font-semibold text-white">
            Side-Effect Ledger ({effects.length})
          </h2>
          <div className="space-y-2.5">
            {effects.map((ef) => (
              <div
                key={ef.effect_id}
                className="flex items-center justify-between rounded-lg border border-[#1F2738] bg-[#0D1017] p-3 font-mono text-xs"
              >
                <div>
                  <p className="text-white">{ef.idempotency_key}</p>
                  <p className="mt-0.5 text-[11px] text-[#8A99B0] tabular-nums">
                    effect {shortId(ef.effect_id, 10)} · e{ef.attempt_epoch}
                  </p>
                </div>
                <StatusBadge status={ef.status} />
              </div>
            ))}
            {effects.length === 0 && (
              <p className="py-6 text-center text-xs text-[#8A99B0]">
                No external side effects recorded.
              </p>
            )}
          </div>
        </section>
      </div>

      {/* Causal Events */}
      <section className="rounded-xl border border-[#1F2738] bg-[#11151E] p-5">
        <h2 className="mb-3 text-sm font-semibold text-white">
          Causal Event Trace ({events.length})
        </h2>
        <div className="space-y-2 font-mono text-xs">
          {events.map((ev) => (
            <div
              key={ev.seq_id}
              className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[#1F2738] bg-[#0D1017] px-3 py-2"
            >
              <div className="flex items-center gap-3">
                <span className="text-[#8A99B0] tabular-nums">#{ev.seq_id}</span>
                {renderEventKindBadge(ev.kind, ev.detail)}
              </div>
              <span className="text-[#8A99B0] tabular-nums">
                {formatTimestamp(ev.ts)}
              </span>
            </div>
          ))}
          {events.length === 0 && (
            <p className="py-6 text-center font-sans text-xs text-[#8A99B0]">
              No events recorded for this task.
            </p>
          )}
        </div>
      </section>
    </div>
  );
}
