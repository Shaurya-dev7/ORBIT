import { useEffect, useId, useRef, useState } from "react";
import { Link } from "react-router-dom";
import {
  AlertTriangle,
  GitFork,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  X,
} from "lucide-react";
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
  const titleId = useId();
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);

  const [tab, setTab] = useState<"recovery" | "replay">("recovery");
  const [scope, setScope] = useState<RecoveryScope>(
    initialPreview && initialPreview.irreversible_effects.length > 0
      ? "local_workspace_only"
      : "full",
  );
  const [ackIrreversible, setAckIrreversible] = useState(false);
  const [skipConflicts, setSkipConflicts] = useState(false);
  const [runSagas, setRunSagas] = useState(false);
  const [preview, setPreview] = useState<RecoveryPreviewDto | null>(
    initialPreview,
  );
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
    setForkAfterStep("");
    setError(null);
  }, [taskId, workspaceId, initialPreview]);

  // Accessible dialog focus management + Escape dismissal
  useEffect(() => {
    if (!open) return;
    previousFocusRef.current = document.activeElement as HTMLElement | null;
    closeBtnRef.current?.focus();

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      previousFocusRef.current?.focus?.();
    };
  }, [open, onClose]);

  // Auto-load recovery preview on drawer open or target task switch when no initialPreview is passed.
  useEffect(() => {
    if (!open || !workspaceId || !taskId || initialPreview) {
      return;
    }
    if (preview && preview.target_task_id === taskId && preview.workspace_id === workspaceId) {
      return;
    }
    let cancelled = false;
    setLoadingPreview(true);
    setError(null);
    void orbitApi
      .previewRecovery(workspaceId, {
        target_task_id: taskId,
        scope,
        acknowledge_irreversible_effects: ackIrreversible,
      })
      .then((resp) => {
        if (cancelled) return;
        setPreview(resp.preview);
        if (resp.preview.irreversible_effects.length > 0) {
          setScope("local_workspace_only");
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : "Failed to load preview");
        }
      })
      .finally(() => {
        if (!cancelled) setLoadingPreview(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, workspaceId, taskId, initialPreview]);

  if (!open) return null;

  const hasIrreversible = (preview?.irreversible_effects.length ?? 0) > 0;
  const blockedReason = !preview
    ? "Load a recovery preview before executing revert."
    : hasIrreversible && scope !== "local_workspace_only"
      ? "Switch scope to local_workspace_only to bypass irreversible external effects."
      : hasIrreversible && !ackIrreversible
        ? "Check the acknowledgment box confirming external side effects remain untouched."
        : null;
  const revertDisabled = executing || Boolean(blockedReason);

  async function handleLoadPreview() {
    if (loadingPreview) return;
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
    if (replaying) return;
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
      aria-labelledby={titleId}
    >
      <div
        className="flex h-full w-full max-w-2xl flex-col border-l border-[#1F2633] bg-[#0D1017] text-[#F1F5F9] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Sticky Header */}
        <div className="sticky top-0 z-10 border-b border-[#1F2633] bg-[#0D1017]">
          <div className="flex items-start justify-between gap-3 px-5 py-4">
            <div className="min-w-0">
              <h2 id={titleId} className="text-sm font-semibold text-white">
                Scoped recovery &amp; honest replay
              </h2>
              <p className="truncate font-mono text-[11px] text-[#8A99B0] tabular-nums">
                task: {taskId} · workspace: {workspaceId || "unassigned"}
              </p>
            </div>
            <button
              ref={closeBtnRef}
              type="button"
              onClick={onClose}
              aria-label="Close recovery drawer"
              className="flex min-h-9 min-w-9 items-center justify-center rounded-md text-[#94A3B8] hover:bg-[#161B26] hover:text-white"
            >
              <X className="h-4 w-4" strokeWidth={1.5} />
            </button>
          </div>

          <div
            role="tablist"
            aria-label="Recovery and replay views"
            className="flex gap-1 px-5"
          >
            <button
              type="button"
              role="tab"
              aria-selected={tab === "recovery"}
              onClick={() => setTab("recovery")}
              className={`inline-flex min-h-10 items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium ${
                tab === "recovery"
                  ? "border-[#3B82F6] text-white"
                  : "border-transparent text-[#94A3B8] hover:text-white"
              }`}
            >
              <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
              Recovery Preview
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "replay"}
              onClick={() => setTab("replay")}
              className={`inline-flex min-h-10 items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium ${
                tab === "replay"
                  ? "border-[#3B82F6] text-white"
                  : "border-transparent text-[#94A3B8] hover:text-white"
              }`}
            >
              <GitFork className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
              Honest 3-Mode Replay
            </button>
          </div>
        </div>

        <div className="flex-1 space-y-5 overflow-y-auto p-5 text-xs">
          {error && (
            <div
              role="alert"
              className="flex items-start gap-2 rounded-md border border-[#EF4444]/40 bg-[#EF4444]/10 p-3 text-[#FCA5A5]"
            >
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" strokeWidth={1.5} />
              <span>{error}</span>
            </div>
          )}

          {tab === "recovery" ? (
            <>
              <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[#1F2633] pb-4">
                <label className="flex items-center gap-2 text-[#CBD5E1]">
                  <span>Scope</span>
                  <select
                    value={scope}
                    onChange={(e) => setScope(e.target.value as RecoveryScope)}
                    className="rounded-md border border-[#2C3547] bg-[#11151E] px-2.5 py-1.5 font-mono text-xs text-white"
                  >
                    <option value="full">full</option>
                    <option value="local_workspace_only">
                      local_workspace_only
                    </option>
                  </select>
                </label>
                <button
                  type="button"
                  onClick={() => void handleLoadPreview()}
                  disabled={loadingPreview || !workspaceId}
                  className="inline-flex min-h-8 items-center gap-1.5 rounded-md border border-[#2C3547] bg-[#161B26] px-3 py-1.5 font-medium text-white hover:bg-[#1E2534] disabled:cursor-not-allowed disabled:opacity-50"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${loadingPreview ? "animate-spin" : ""}`}
                    strokeWidth={1.5}
                    aria-hidden="true"
                  />
                  {loadingPreview ? "Loading..." : "Refresh Preview"}
                </button>
              </div>

              {preview && (
                <div className="divide-y divide-[#1F2633]">
                  {/* Bucket A: Local Workspace Files */}
                  <section className="space-y-2.5 pb-5">
                    <h3 className="text-xs font-semibold text-white">
                      Local workspace files ({preview.file_actions.length})
                    </h3>
                    {preview.file_actions.length === 0 ? (
                      <p className="text-[#94A3B8]">No local file deltas.</p>
                    ) : (
                      <div className="space-y-2">
                        {preview.file_actions.map((a, idx) => {
                          const isConflict = a.action === "dependency_conflict";
                          return (
                            <div
                              key={idx}
                              className={`rounded-md border p-3 font-mono text-[11px] ${
                                isConflict
                                  ? "border-[#F59E0B]/45 bg-[#F59E0B]/10 text-[#FCD34D]"
                                  : "border-[#1F2633] bg-[#11151E] text-[#CBD5E1]"
                              }`}
                            >
                              <div className="flex flex-wrap items-center justify-between gap-2">
                                <span className="font-semibold text-white">
                                  {a.rel_path}
                                </span>
                                <span className="rounded border border-current/30 px-1.5 py-0.5 text-[10px] uppercase">
                                  {isConflict ? "Sibling Dependency Conflict" : a.action}
                                </span>
                              </div>
                              {isConflict && a.conflicting_task_ids && (
                                <div className="mt-2 flex flex-wrap items-center gap-1.5">
                                  <span className="font-sans text-[#FCD34D]">
                                    Sibling conflict task(s):
                                  </span>
                                  {a.conflicting_task_ids.map((sid) => (
                                    <Link
                                      key={sid}
                                      to={`/tasks/${sid}`}
                                      className="rounded border border-[#F59E0B]/40 bg-[#0B0D12] px-1.5 py-0.5 text-[#FCD34D] hover:underline"
                                    >
                                      {sid}
                                    </Link>
                                  ))}
                                </div>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </section>

                  {/* Bucket B: Pre-Registered LIFO Saga Compensators */}
                  {preview.saga_compensations.length > 0 && (
                    <section className="space-y-2.5 py-5">
                      <h3 className="text-xs font-semibold text-white">
                        Pre-registered LIFO saga compensators (
                        {preview.saga_compensations.length})
                      </h3>
                      <div className="divide-y divide-[#1F2633] rounded-md border border-[#1F2633] bg-[#11151E] font-mono text-[11px]">
                        {preview.saga_compensations.map((s) => (
                          <div
                            key={s.effect_id}
                            className="flex items-center justify-between px-3 py-2"
                          >
                            <span className="text-white tabular-nums">
                              #{s.step_seq} · {s.compensator_tool_id}
                            </span>
                            <span className="text-[#94A3B8]">
                              {s.status ?? "planned"}
                            </span>
                          </div>
                        ))}
                      </div>
                    </section>
                  )}

                  {/* Bucket C: Irreversible External Effects + Safety Wall */}
                  <section className="space-y-4 pt-5">
                    {hasIrreversible && (
                      <div className="space-y-2.5 rounded-md border border-[#EF4444]/50 bg-[#EF4444]/10 p-4 text-[#FCA5A5]">
                        <div className="flex items-start gap-2.5">
                          <ShieldAlert
                            className="mt-0.5 h-4 w-4 shrink-0 text-[#F87171]"
                            strokeWidth={1.5}
                          />
                          <div>
                            <div className="font-semibold text-white">
                              Irreversible External Effects Detected
                            </div>
                            <p className="mt-1">
                              External side effects such as emails/webhooks CANNOT
                              be rolled back. Only local workspace files can be
                              reverted.
                            </p>
                          </div>
                        </div>
                        <ul className="list-disc space-y-1 pl-6 font-mono text-[11px]">
                          {preview.irreversible_effects.map((e) => (
                            <li key={e.effect_id}>
                              {e.capability}
                              {e.status && String(e.status).trim().length > 0
                                ? ` [${e.status}]`
                                : ""}
                            </li>
                          ))}
                        </ul>
                        <label className="flex cursor-pointer items-center gap-2.5 pt-1 text-white">
                          <input
                            type="checkbox"
                            checked={ackIrreversible}
                            onChange={(e) => setAckIrreversible(e.target.checked)}
                          />
                          I acknowledge external side effects will remain untouched
                        </label>
                      </div>
                    )}

                    <div className="flex flex-wrap items-center gap-5 text-[#CBD5E1]">
                      <label className="flex cursor-pointer items-center gap-2">
                        <input
                          type="checkbox"
                          checked={skipConflicts}
                          onChange={(e) => setSkipConflicts(e.target.checked)}
                        />
                        Skip conflicted sibling files
                      </label>
                      <label className="flex cursor-pointer items-center gap-2">
                        <input
                          type="checkbox"
                          checked={runSagas}
                          onChange={(e) => setRunSagas(e.target.checked)}
                        />
                        Run deterministic LIFO compensators
                      </label>
                    </div>

                    <div className="flex flex-wrap items-center gap-3">
                      <button
                        type="button"
                        onClick={() => void handleExecuteRevert()}
                        disabled={revertDisabled}
                        className="inline-flex min-h-9 items-center gap-1.5 rounded-md bg-[#3B82F6] px-4 py-2 text-xs font-semibold text-white hover:bg-[#2563EB] disabled:cursor-not-allowed disabled:opacity-40"
                      >
                        <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
                        {executing ? "Reverting..." : "Execute Revert"}
                      </button>
                      {blockedReason && (
                        <span className="text-[11px] text-[#FCD34D]">
                          {blockedReason}
                        </span>
                      )}
                    </div>
                  </section>
                </div>
              )}

              {execResult && (
                <div className="rounded-md border border-[#10B981]/35 bg-[#10B981]/10 p-3.5 text-[#34D399]">
                  <div className="font-semibold">
                    Recovery {execResult.recovery_id} ({execResult.status})
                  </div>
                  <div className="mt-1 font-mono text-[11px] tabular-nums">
                    Badges: {execResult.badges.join(", ") || "none"} · Reverted:{" "}
                    {(execResult.reverted_local_files ?? execResult.reverted_files ?? []).length}{" "}
                    · Skipped conflicts:{" "}
                    {execResult.skipped_dependency_conflicts.length}
                  </div>
                </div>
              )}
            </>
          ) : (
            <div className="space-y-4">
              <div className="space-y-2.5" role="radiogroup" aria-label="Replay mode">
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
                    className={`flex cursor-pointer items-start gap-3 rounded-md border p-3.5 transition-colors ${
                      replayMode === m.id
                        ? "border-[#3B82F6] bg-[#3B82F6]/10"
                        : "border-[#1F2633] bg-[#11151E] hover:border-[#334155]"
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
                      <div className="mt-0.5 text-[#94A3B8]">{m.desc}</div>
                    </div>
                  </label>
                ))}
              </div>

              {replayMode === "hybrid_fork" && (
                <label className="block text-[#CBD5E1]">
                  <span>Fork after step (optional)</span>
                  <input
                    type="text"
                    value={forkAfterStep}
                    onChange={(e) => setForkAfterStep(e.target.value)}
                    placeholder="e.g. step-1"
                    className="mt-1.5 block w-full rounded-md border border-[#2C3547] bg-[#11151E] px-3 py-2 font-mono text-white"
                  />
                </label>
              )}

              <button
                type="button"
                onClick={() => void handleRunReplay()}
                disabled={replaying}
                className="inline-flex min-h-9 items-center gap-1.5 rounded-md bg-[#3B82F6] px-4 py-2 text-xs font-semibold text-white hover:bg-[#2563EB] disabled:cursor-not-allowed disabled:opacity-50"
              >
                <GitFork className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
                {replaying ? "Running..." : "Start Honest Replay"}
              </button>

              {replayResult && (
                <div className="space-y-2 rounded-md border border-[#1F2633] bg-[#11151E] p-3.5 font-mono text-[11px]">
                  <div className="text-white">
                    mode: {replayResult.mode} · zero_external_io:{" "}
                    {String(replayResult.zero_external_io)}
                  </div>
                  {replayResult.forked_task_id && (
                    <div>
                      <Link
                        to={`/tasks/${replayResult.forked_task_id}`}
                        className="text-[#60A5FA] hover:underline"
                      >
                        forked_task_id: {replayResult.forked_task_id}
                      </Link>
                    </div>
                  )}
                  <div className="text-[#94A3B8]">
                    replayed_steps: {replayResult.replayed_steps.join(", ") || "—"}
                  </div>
                  {replayResult.skipped_committed_effects.length > 0 && (
                    <div className="space-y-1.5 pt-1 text-[#FCD34D]">
                      <div className="font-sans font-semibold">
                        Skipped committed effects
                      </div>
                      {replayResult.skipped_committed_effects.map((e, idx) => (
                        <div key={idx} className="flex flex-wrap items-center gap-2">
                          <span>{e.capability}</span>
                          <span className="rounded border border-[#F59E0B]/40 bg-[#F59E0B]/10 px-1.5 py-0.5 text-[10px]">
                            {e.status ?? "ALREADY_COMMITTED_SKIPPED"}
                          </span>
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
