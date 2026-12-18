import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";

export function ApprovalsPage() {
  const qc = useQueryClient();
  const { data, isLoading } = useQuery({
    queryKey: ["pending-approvals"],
    queryFn: orbitApi.pendingApprovals,
    refetchInterval: 4000,
  });

  const resolveMut = useMutation({
    mutationFn: ({ effectId, target }: { effectId: string; target: "succeeded" | "failed" }) =>
      orbitApi.resolveEffect(effectId, target, "ops-ui", "Resolved from ORBIT Ops UI"),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["pending-approvals"] });
      void qc.invalidateQueries({ queryKey: ["dashboard-summary"] });
    },
  });

  const approvePlanMut = useMutation({
    mutationFn: (planId: string) => orbitApi.approvePlan(planId),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["pending-approvals"] }),
  });

  const approveToolMut = useMutation({
    mutationFn: (toolId: string) => orbitApi.approveToolPin(toolId),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["pending-approvals"] }),
  });

  if (isLoading) {
    return <div className="text-sm text-slate-400">Loading pending approvals...</div>;
  }

  return (
    <div className="space-y-6">
      <h1 className="text-2xl font-semibold text-white">Human-in-the-Loop Approvals</h1>

      <section className="rounded-xl border border-slate-800 bg-[#151922] p-4">
        <h2 className="mb-3 text-sm font-semibold text-white">
          OUTCOME_UNKNOWN Effects (INV-05)
        </h2>
        <div className="space-y-2">
          {(data?.outcome_unknown_effects ?? []).map((eff) => (
            <div
              key={eff.effect_id}
              className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-slate-800 bg-[#0B0D12] p-3 text-xs"
            >
              <div>
                <div className="font-mono text-slate-200">{eff.effect_id}</div>
                <div className="text-slate-400">
                  Task {eff.task_id} · Epoch {eff.attempt_epoch} · Key {eff.idempotency_key}
                </div>
              </div>
              <div className="flex items-center gap-2">
                <StatusBadge status={eff.status} />
                <button
                  type="button"
                  onClick={() => resolveMut.mutate({ effectId: eff.effect_id, target: "succeeded" })}
                  className="rounded bg-emerald-500/20 px-2.5 py-1 text-emerald-300 hover:bg-emerald-500/30"
                >
                  Mark Succeeded
                </button>
                <button
                  type="button"
                  onClick={() => resolveMut.mutate({ effectId: eff.effect_id, target: "failed" })}
                  className="rounded bg-rose-500/20 px-2.5 py-1 text-rose-300 hover:bg-rose-500/30"
                >
                  Mark Failed
                </button>
              </div>
            </div>
          ))}
          {(data?.outcome_unknown_effects ?? []).length === 0 && (
            <div className="text-xs text-slate-500">No OUTCOME_UNKNOWN effects awaiting approval.</div>
          )}
        </div>
      </section>

      <section className="rounded-xl border border-slate-800 bg-[#151922] p-4">
        <h2 className="mb-3 text-sm font-semibold text-white">Pending Execution Plans</h2>
        <div className="space-y-2">
          {(data?.pending_plans ?? []).map((p) => (
            <div
              key={p.plan_id}
              className="flex items-center justify-between rounded-lg border border-slate-800 bg-[#0B0D12] p-3 text-xs"
            >
              <div>
                <div className="font-medium text-slate-200">{p.goal}</div>
                <div className="font-mono text-slate-500">{p.plan_id}</div>
              </div>
              <button
                type="button"
                onClick={() => approvePlanMut.mutate(p.plan_id)}
                className="rounded bg-[#38BDF8]/20 px-3 py-1 text-[#38BDF8] hover:bg-[#38BDF8]/30"
              >
                Approve Plan
              </button>
            </div>
          ))}
          {(data?.pending_plans ?? []).length === 0 && (
            <div className="text-xs text-slate-500">No plans awaiting approval.</div>
          )}
        </div>
      </section>

      <section className="rounded-xl border border-slate-800 bg-[#151922] p-4">
        <h2 className="mb-3 text-sm font-semibold text-white">Quarantined MCP Tools</h2>
        <div className="space-y-2">
          {(data?.quarantined_tools ?? []).map((t) => (
            <div
              key={t.tool_id}
              className="flex items-center justify-between rounded-lg border border-slate-800 bg-[#0B0D12] p-3 text-xs"
            >
              <div>
                <div className="font-medium text-slate-200">{t.name}</div>
                <div className="text-slate-500">
                  {t.kind} · {t.trust_level}
                </div>
              </div>
              <button
                type="button"
                onClick={() => approveToolMut.mutate(t.tool_id)}
                className="rounded bg-[#8B5CF6]/20 px-3 py-1 text-[#8B5CF6] hover:bg-[#8B5CF6]/30"
              >
                Approve Pin
              </button>
            </div>
          ))}
          {(data?.quarantined_tools ?? []).length === 0 && (
            <div className="text-xs text-slate-500">No quarantined tools.</div>
          )}
        </div>
      </section>
    </div>
  );
}
