import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, ShieldAlert, X } from "lucide-react";
import { orbitApi } from "../api/client";
import type { ResolvedEffectTarget } from "../api/types";
import { StatusBadge } from "../components/StatusBadge";
import { formatTimestamp, shortId } from "../lib/format";

export default function ApprovalsPage() {
  const queryClient = useQueryClient();
  const [pinDigests, setPinDigests] = useState<Record<string, string>>({});

  const approvalsQuery = useQuery({
    queryKey: ["pendingApprovals"],
    queryFn: orbitApi.pendingApprovals,
    refetchInterval: 3000,
  });

  const resolveEffect = useMutation({
    mutationFn: ({
      effectId,
      resolvedStatus,
    }: {
      effectId: string;
      resolvedStatus: ResolvedEffectTarget;
    }) =>
      orbitApi.resolveEffect(
        effectId,
        resolvedStatus,
        "web_operator",
        `Resolved as ${resolvedStatus} from Approvals Queue`
      ),
    onSuccess: () => void queryClient.invalidateQueries(),
  });

  const approvePlan = useMutation({
    mutationFn: (planId: string) => orbitApi.approvePlan(planId),
    onSuccess: () => void queryClient.invalidateQueries(),
  });

  const approveToolPin = useMutation({
    mutationFn: ({
      toolId,
      pinnedDefinitionDigest,
    }: {
      toolId: string;
      pinnedDefinitionDigest: string;
    }) => orbitApi.approveToolPin(toolId, pinnedDefinitionDigest),
    onSuccess: () => void queryClient.invalidateQueries(),
  });

  const data = approvalsQuery.data;
  const effects = data?.outcome_unknown_effects ?? [];
  const plans = data?.pending_plans ?? [];
  const tools = data?.quarantined_tools ?? [];
  const total = effects.length + plans.length + tools.length;

  return (
    <div className="space-y-6">
      <div>
        <h1 className="text-lg font-semibold text-white">
          Approvals & Safety Queue ({total})
        </h1>
        <p className="mt-0.5 text-xs text-[#94A3B8]">
          Human-in-the-loop resolution for OUTCOME_UNKNOWN external effects, gated execution plans, and quarantined MCP tool pins.
        </p>
      </div>

      {/* OUTCOME_UNKNOWN Effects */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <div className="mb-3 flex items-center gap-2">
          <ShieldAlert className="h-4 w-4 text-[#FBBF24]" />
          <h2 className="text-sm font-semibold text-white">
            Ambiguous External Effects (OUTCOME_UNKNOWN) ({effects.length})
          </h2>
        </div>

        <div className="space-y-2.5">
          {effects.map((ef) => (
            <div
              key={ef.effect_id}
              className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[#F59E0B]/30 bg-[#0D1017] p-3.5"
            >
              <div className="font-mono text-xs">
                <div className="flex items-center gap-2">
                  <span className="font-semibold text-white">{ef.idempotency_key}</span>
                  <StatusBadge status={ef.status} />
                </div>
                <p className="mt-1 text-[11px] text-[#94A3B8]">
                  effect {shortId(ef.effect_id, 12)} · task {shortId(ef.task_id, 12)} · e
                  {ef.attempt_epoch} · {formatTimestamp(ef.updated_at)}
                </p>
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() =>
                    resolveEffect.mutate({
                      effectId: ef.effect_id,
                      resolvedStatus: "succeeded",
                    })
                  }
                  disabled={resolveEffect.isPending}
                  className="inline-flex items-center gap-1 rounded-md bg-[#10B981] px-3 py-1.5 text-xs font-medium text-[#0B0D12] hover:bg-[#34D399]"
                >
                  <Check className="h-3.5 w-3.5" />
                  Confirm Succeeded
                </button>
                <button
                  type="button"
                  onClick={() =>
                    resolveEffect.mutate({
                      effectId: ef.effect_id,
                      resolvedStatus: "failed_safe",
                    })
                  }
                  disabled={resolveEffect.isPending}
                  className="inline-flex items-center gap-1 rounded-md border border-[#F43F5E]/40 bg-[#F43F5E]/10 px-3 py-1.5 text-xs font-medium text-[#FB7185] hover:bg-[#F43F5E]/20"
                >
                  <X className="h-3.5 w-3.5" />
                  Mark Failed Safe
                </button>
              </div>
            </div>
          ))}
          {effects.length === 0 && (
            <p className="py-4 text-xs text-[#64748B]">
              No OUTCOME_UNKNOWN side effects awaiting resolution.
            </p>
          )}
        </div>
      </section>

      {/* Pending Plans */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <h2 className="mb-3 text-sm font-semibold text-white">
          Pending Execution Plans ({plans.length})
        </h2>
        <div className="space-y-2.5">
          {plans.map((pl) => (
            <div
              key={pl.plan_id}
              className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[#1F2633] bg-[#0D1017] p-3.5"
            >
              <div>
                <p className="text-sm font-medium text-white">{pl.goal}</p>
                <p className="mt-1 font-mono text-[11px] text-[#64748B]">
                  plan {shortId(pl.plan_id, 12)} · workflow {shortId(pl.workflow_id, 10)}
                </p>
              </div>
              <button
                type="button"
                onClick={() => approvePlan.mutate(pl.plan_id)}
                disabled={approvePlan.isPending}
                className="rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white hover:bg-[#2563EB]"
              >
                Approve Plan
              </button>
            </div>
          ))}
          {plans.length === 0 && (
            <p className="py-4 text-xs text-[#64748B]">
              No execution plans waiting for approval.
            </p>
          )}
        </div>
      </section>

      {/* Quarantined MCP Tools */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <h2 className="mb-3 text-sm font-semibold text-white">
          Quarantined MCP Tools (Pin Drift) ({tools.length})
        </h2>
        <div className="space-y-2.5">
          {tools.map((t) => {
            const digestValue = pinDigests[t.tool_id] ?? t.pinned_definition_digest ?? "";
            return (
              <div
                key={t.tool_id}
                className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[#F43F5E]/30 bg-[#0D1017] p-3.5"
              >
                <div className="min-w-0 flex-1 font-mono text-xs">
                  <p className="font-semibold text-white">{t.name}</p>
                  <p className="mt-0.5 text-[11px] text-[#94A3B8]">
                    {t.kind} · {t.trust_level} · {t.side_effect_class}
                  </p>
                  {t.pinned_definition_digest && (
                    <p className="mt-1 truncate text-[11px] text-[#64748B] tabular-nums">
                      current pin: {t.pinned_definition_digest}
                    </p>
                  )}
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <input
                    value={digestValue}
                    onChange={(e) =>
                      setPinDigests((prev) => ({ ...prev, [t.tool_id]: e.target.value }))
                    }
                    aria-label={`Pinned SHA-256 digest for ${t.name}`}
                    placeholder="64-char SHA-256 digest"
                    className="w-64 rounded-md border border-[#1F2633] bg-[#0B0D12] px-2.5 py-1.5 font-mono text-[11px] text-white placeholder-[#64748B] focus:border-[#3B82F6] focus:outline-none"
                  />
                  <button
                    type="button"
                    onClick={() =>
                      approveToolPin.mutate({
                        toolId: t.tool_id,
                        pinnedDefinitionDigest: digestValue.trim(),
                      })
                    }
                    disabled={approveToolPin.isPending || digestValue.trim().length !== 64}
                    className="rounded-md border border-[#1F2633] bg-[#161B26] px-3 py-1.5 text-xs font-medium text-white hover:border-[#3B82F6] disabled:opacity-50"
                  >
                    Approve Updated Pin
                  </button>
                </div>
              </div>
            );
          })}
          {tools.length === 0 && (
            <p className="py-4 text-xs text-[#64748B]">
              No quarantined tools detected.
            </p>
          )}
        </div>
      </section>
    </div>
  );
}
