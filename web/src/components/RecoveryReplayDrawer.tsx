import { useEffect, useState } from "react";
import { AlertTriangle, GitFork, RotateCcw, X } from "lucide-react";
import { orbitApi } from "../api/client";
import type {
  ExecuteRecoveryResponseDto,
  HonestReplayMode,
  HonestReplayResponseDto,
  RecoveryPreviewDto,
  RecoveryScope,
} from "../api/types";

interface RecoveryReplayDrawerProps {
  open: boolean;
  onClose: () => void;
  taskId: string;
  workspaceId: string;
  initialPreview?: RecoveryPreviewDto | null;
}

export function RecoveryReplayDrawer({
  open,
  onClose,
  taskId,
  workspaceId,
  initialPreview = null,
}: RecoveryReplayDrawerProps) {
  const [tab, setTab] = useState<"recovery" | "replay">("recovery");
  const [scope, setScope] = useState<RecoveryScope>(
    initialPreview && initialPreview.irreversible_effects.length > 0
      ? "local_workspace_only"
      : "full",
  );
  const [ackIrreversible, setAckIrreversible] = useState(false);
  const [skipConflicts, setSkipConflicts] = useState(false);
  const [runSagas, setRunSagas] = useState(false);
  const [preview, setPreview] = useState<RecoveryPreviewDto | null>(initialPreview);
  const [execResult, setExecResult] =
    useState<ExecuteRecoveryResponseDto | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);
  const [executing, setExecuting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Honest 3-mode replay state
  const [replayMode, setReplayMode] =
    useState<HonestReplayMode>("forensic_inspect");
  const [forkAfterStep, setForkAfterStep] = useState("");
  const [replayResult, setReplayResult] =
    useState<HonestReplayResponseDto | null>(null);
  const [replaying, setReplaying] = useState(false);

  useEffect(() => {
    setPreview(initialPreview);
    setScope(
      initialPreview && initialPreview.irreversible_effects.length > 0
        ? "local_workspace_only"
        : "full",
    );
    setAckIrreversible(false);
    setSkipConflicts(false);
    setRunSagas(false);
    setExecResult(null);
    setReplayResult(null);
    setError(null);
  }, [taskId, workspaceId, initialPreview]);

  if (!open) return null;

  const hasIrreversible = (preview?.irreversible_effects.length ?? 0) > 0;
  const revertDisabled =
    executing ||
    !preview ||
    (hasIrreversible && (scope !== "local_workspace_only" || !ackIrreversible));

  async function handleLoadPreview() {
    setLoadingPreview(true);
    setError(null);
    setExecResult(null);
    try {
      const resp = await orbitApi.previewRecovery(workspaceId, {
        target_task_id: taskId,
        scope,
        acknowledge_irreversible_effects: ackIrreversible,
      });
      setPreview(resp.preview);
      if (resp.preview.irreversible_effects.length > 0) {
        setScope("local_workspace_only");
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load preview");
    } finally {
      setLoadingPreview(false);
    }
  }

  async function handleExecuteRevert() {
    if (revertDisabled) return;
    setExecuting(true);
    setError(null);
    try {
      const resp = await orbitApi.executeRecovery(workspaceId, {
        target_task_id: taskId,
        scope,
        acknowledge_irreversible_effects: ackIrreversible,
        skip_conflicted_files: skipConflicts,
        run_saga_compensations: runSagas,
      });
      setExecResult(resp);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Revert failed");
    } finally {
      setExecuting(false);
    }
  }

  async function handleRunReplay() {
    setReplaying(true);
    setError(null);
    try {
      const resp = await orbitApi.honestReplay(taskId, {
        mode: replayMode,
        workspace_id: workspaceId || undefined,
        fork_after_step:
          replayMode === "hybrid_fork" && forkAfterStep.trim()
            ? forkAfterStep.trim()
            : undefined,
      });
      setReplayResult(resp);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Replay failed");
    } finally {
      setReplaying(false);
    }
  }

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-black/70"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-label="Scoped Recovery and Honest Replay"
    >
      <div
        className="flex h-full w-full max-w-2xl flex-col border-l border-[#1F2633] bg-[#0D1017] text-[#F1F5F9] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[#1F2633] px-5 py-4">
          <div>
            <h2 className="text-sm font-semibold text-white">
              Scoped Recovery &amp; Honest Replay
            </h2>
            <p className="font-mono text-[11px] text-[#64748B]">
              task: {taskId} · workspace: {workspaceId}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close recovery drawer"
            className="rounded p-1.5 text-[#94A3B8] hover:bg-[#161B26] hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex border-b border-[#1F2633] px-5">
          <button
            type="button"
            onClick={() => setTab("recovery")}
            className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2.5 text-xs font-medium ${
              tab === "recovery"
                ? "border-[#3B82F6] text-white"
                : "border-transparent text-[#94A3B8] hover:text-white"
            }`}
          >
            <RotateCcw className="h-3.5 w-3.5" />
            Recovery Preview
          </button>
          <button
            type="button"
            onClick={() => setTab("replay")}
            className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2.5 text-xs font-medium ${
              tab === "replay"
                ? "border-[#3B82F6] text-white"
                : "border-transparent text-[#94A3B8] hover:text-white"
            }`}
          >
            <GitFork className="h-3.5 w-3.5" />
            Honest 3-Mode Replay
          </button>
        </div>

        <div className="flex-1 space-y-4 overflow-y-auto p-5 text-xs">
          {error && (
            <div className="rounded border border-[#EF4444]/40 bg-[#EF4444]/10 p-3 text-[#FCA5A5]">
              {error}
            </div>
          )}

          {tab === "recovery" ? (
            <>
              <div className="flex flex-wrap items-center gap-3">
                <label className="text-[#94A3B8]">
                  Scope:
                  <select
                    value={scope}
                    onChange={(e) => setScope(e.target.value as RecoveryScope)}
                    className="ml-2 rounded border border-[#2C3547] bg-[#11151E] px-2 py-1 text-white"
                  >
                    <option value="full">full</option>
                    <option value="local_workspace_only">
                      local_workspace_only
                    </option>
                  </select>
                </label>
                <button
                  type="button"
                  onClick={handleLoadPreview}
                  disabled={loadingPreview}
                  className="rounded border border-[#2C3547] bg-[#161B26] px-3 py-1 font-medium text-white hover:bg-[#1E2534] disabled:opacity-50"
                >
                  {loadingPreview ? "Loading..." : "Refresh Preview"}
                </button>
              </div>

              {hasIrreversible && (
                <div className="space-y-2 rounded-lg border border-[#EF4444]/50 bg-[#EF4444]/10 p-3.5 text-[#FCA5A5]">
                  <div className="flex items-start gap-2">
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-[#F87171]" />
                    <div>
                      <div className="font-semibold text-white">
                        Irreversible External Effects Detected
                      </div>
                      <p className="mt-1">
                        External side effects such as emails/webhooks CANNOT be
                        rolled back. Only local workspace files can be reverted.
                      </p>
                    </div>
                  </div>
                  <ul className="list-disc pl-6 font-mono text-[11px]">
                    {preview!.irreversible_effects.map((e) => (
                      <li key={e.effect_id}>
                        {e.capability} [{e.status}]
                      </li>
                    ))}
                  </ul>
                  <label className="flex items-center gap-2 pt-1 text-white">
                    <input
                      type="checkbox"
                      checked={ackIrreversible}
                      onChange={(e) => setAckIrreversible(e.target.checked)}
                    />
                    I acknowledge external side effects will remain untouched
                  </label>
                </div>
              )}

              {preview && (
                <div className="space-y-4">
                  <section className="space-y-2">
                    <h3 className="font-semibold uppercase tracking-wider text-[#94A3B8]">
                      File Actions ({preview.file_actions.length})
                    </h3>
                    {preview.file_actions.length === 0 ? (
                      <p className="text-[#64748B]">No local file deltas.</p>
                    ) : (
                      <div className="space-y-1.5">
                        {preview.file_actions.map((a, idx) => {
                          const isConflict = a.action === "dependency_conflict";
                          return (
                            <div
                              key={idx}
                              className={`rounded border p-2.5 font-mono text-[11px] ${
                                isConflict
                                  ? "border-[#F59E0B]/40 bg-[#F59E0B]/10 text-[#FCD34D]"
                                  : "border-[#1F2633] bg-[#11151E] text-[#CBD5E1]"
                              }`}
                            >
                              <div className="flex items-center justify-between">
                                <span className="font-semibold text-white">
                                  {a.rel_path}
                                </span>
                                <span>{a.action}</span>
                              </div>
                              {isConflict && a.conflicting_task_ids && (
                                <div className="mt-1">
                                  Sibling conflict task(s):{" "}
                                  {a.conflicting_task_ids.join(", ")}
                                </div>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </section>

                  {preview.saga_compensations.length > 0 && (
                    <section className="space-y-2">
                      <h3 className="font-semibold uppercase tracking-wider text-[#94A3B8]">
                        COMPENSATED_SAGA LIFO Steps (
                        {preview.saga_compensations.length})
                      </h3>
                      <div className="space-y-1 rounded border border-[#1F2633] bg-[#11151E] p-3 font-mono text-[11px]">
                        {preview.saga_compensations.map((s) => (
                          <div key={s.effect_id}>
                            #{s.step_seq} · {s.compensator_tool_id} (
                            {s.status ?? "planned"})
                          </div>
                        ))}
                      </div>
                    </section>
                  )}

                  <div className="flex flex-wrap items-center gap-4 pt-1 text-[#CBD5E1]">
                    <label className="flex items-center gap-2">
                      <input
                        type="checkbox"
                        checked={skipConflicts}
                        onChange={(e) => setSkipConflicts(e.target.checked)}
                      />
                      Skip conflicted sibling files
                    </label>
                    <label className="flex items-center gap-2">
                      <input
                        type="checkbox"
                        checked={runSagas}
                        onChange={(e) => setRunSagas(e.target.checked)}
                      />
                      Run deterministic LIFO compensators
                    </label>
                  </div>

                  <button
                    type="button"
                    onClick={handleExecuteRevert}
                    disabled={revertDisabled}
                    className="rounded-md bg-[#3B82F6] px-4 py-2 text-xs font-semibold text-white hover:bg-[#2563EB] disabled:cursor-not-allowed disabled:opacity-40"
                  >
                    {executing ? "Reverting..." : "Execute Revert"}
                  </button>
                </div>
              )}

              {execResult && (
                <div className="rounded-lg border border-[#10B981]/30 bg-[#10B981]/10 p-3 text-[#34D399]">
                  <div className="font-semibold">
                    Recovery {execResult.recovery_id} ({execResult.status})
                  </div>
                  <div className="mt-1 font-mono text-[11px]">
                    Badges: {execResult.badges.join(", ") || "none"} · Reverted:{" "}
                    {(execResult.reverted_local_files ?? execResult.reverted_files ?? []).length} · Skipped conflicts:{" "}
                    {execResult.skipped_dependency_conflicts.length}
                  </div>
                </div>
              )}
            </>
          ) : (
            <div className="space-y-4">
              <div className="space-y-2">
                {(
                  [
                    {
                      id: "forensic_inspect",
                      title: "Forensic Inspect — 0 execution",
                      desc: "Inspect checkpoints, base_tree_sha, and recorded receipt proof with zero network or worker calls.",
                    },
                    {
                      id: "recorded_replay",
                      title: "Recorded Replay — $0 / 0 external I/O",
                      desc: "Replay recorded step outputs deterministically with base_tree_sha verification.",
                    },
                    {
                      id: "hybrid_fork",
                      title: "Hybrid Fork — replay 1..N then branch live",
                      desc: "Fork a new task after a chosen step; committed external effects are marked ALREADY_COMMITTED_SKIPPED.",
                    },
                  ] as const
                ).map((m) => (
                  <label
                    key={m.id}
                    className={`flex cursor-pointer items-start gap-2.5 rounded-lg border p-3 ${
                      replayMode === m.id
                        ? "border-[#3B82F6] bg-[#3B82F6]/10"
                        : "border-[#1F2633] bg-[#11151E]"
                    }`}
                  >
                    <input
                      type="radio"
                      name="replayMode"
                      checked={replayMode === m.id}
                      onChange={() => setReplayMode(m.id)}
                      className="mt-0.5"
                    />
                    <div>
                      <div className="font-semibold text-white">{m.title}</div>
                      <div className="text-[#94A3B8]">{m.desc}</div>
                    </div>
                  </label>
                ))}
              </div>

              {replayMode === "hybrid_fork" && (
                <label className="block text-[#94A3B8]">
                  Fork after step (optional):
                  <input
                    type="text"
                    value={forkAfterStep}
                    onChange={(e) => setForkAfterStep(e.target.value)}
                    placeholder="e.g. step-1"
                    className="mt-1 block w-full rounded border border-[#2C3547] bg-[#11151E] px-3 py-1.5 font-mono text-white"
                  />
                </label>
              )}

              <button
                type="button"
                onClick={handleRunReplay}
                disabled={replaying}
                className="rounded-md bg-[#3B82F6] px-4 py-2 text-xs font-semibold text-white hover:bg-[#2563EB] disabled:opacity-50"
              >
                {replaying ? "Running..." : "Start Honest Replay"}
              </button>

              {replayResult && (
                <div className="space-y-2 rounded-lg border border-[#1F2633] bg-[#11151E] p-3 font-mono text-[11px]">
                  <div className="text-white">
                    mode: {replayResult.mode} · zero_external_io:{" "}
                    {String(replayResult.zero_external_io)}
                  </div>
                  {replayResult.forked_task_id && (
                    <div className="text-[#60A5FA]">
                      forked_task_id: {replayResult.forked_task_id}
                    </div>
                  )}
                  <div className="text-[#94A3B8]">
                    replayed_steps: {replayResult.replayed_steps.join(", ") || "—"}
                  </div>
                  {replayResult.skipped_committed_effects.length > 0 && (
                    <div className="space-y-1 pt-1 text-[#FBBF24]">
                      <div>Skipped Committed Effects:</div>
                      {replayResult.skipped_committed_effects.map((e, idx) => (
                        <div key={idx}>
                          {e.capability} — {e.status ?? "ALREADY_COMMITTED_SKIPPED"}
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
