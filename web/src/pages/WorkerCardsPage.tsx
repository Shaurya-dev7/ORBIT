import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ShieldCheck, Play, AlertTriangle, RefreshCw } from "lucide-react";
import { orbitApi } from "../api/client";
import { TrustTierBadge } from "../components/TrustTierBadge";

type TabId = "inspector" | "queue" | "schedules";

export default function WorkerCardsPage() {
  const qc = useQueryClient();
  const [tab, setTab] = useState<TabId>("inspector");
  const [selectedCardId, setSelectedCardId] = useState<string>("");
  const [reviewNote, setReviewNote] = useState("");
  const [showA2a, setShowA2a] = useState(false);
  const [lastTrigger, setLastTrigger] = useState<Record<string, unknown> | null>(null);

  const cardsQuery = useQuery({
    queryKey: ["workerCards"],
    queryFn: () => orbitApi.listWorkerCards(),
  });
  const cards = cardsQuery.data?.worker_cards ?? [];

  useEffect(() => {
    if (!selectedCardId && cards.length > 0) {
      setSelectedCardId(String(cards[0].card_id ?? ""));
    }
  }, [cards, selectedCardId]);

  useEffect(() => {
    setShowA2a(false);
  }, [selectedCardId]);

  const autonomyQuery = useQuery({
    queryKey: ["cardAutonomy", selectedCardId],
    queryFn: () => orbitApi.getCardAutonomy(selectedCardId, true),
    enabled: Boolean(selectedCardId),
  });

  const auditQuery = useQuery({
    queryKey: ["cardAuditLog", selectedCardId],
    queryFn: () => orbitApi.listCardAuditLog(selectedCardId),
    enabled: Boolean(selectedCardId),
  });

  const a2aQuery = useQuery({
    queryKey: ["cardA2a", selectedCardId],
    queryFn: () => orbitApi.getWorkerCardA2a(selectedCardId),
    enabled: Boolean(selectedCardId) && showA2a,
  });

  const promotionsQuery = useQuery({
    queryKey: ["autonomyPromotions"],
    queryFn: () => orbitApi.listTrustPromotions(),
  });
  const promotions = promotionsQuery.data?.promotions ?? [];
  const pendingCount = promotions.filter((p) => p.status === "pending").length;

  const schedulesQuery = useQuery({
    queryKey: ["cardSchedules"],
    queryFn: () => orbitApi.listCardSchedules(),
  });
  const schedules = schedulesQuery.data?.schedules ?? [];

  const decideMutation = useMutation({
    mutationFn: ({ id, approve }: { id: string; approve: boolean }) =>
      orbitApi.decideTrustPromotion(id, approve, reviewNote),
    onSuccess: () => {
      setReviewNote("");
      void qc.invalidateQueries({ queryKey: ["autonomyPromotions"] });
      void qc.invalidateQueries({ queryKey: ["workerCards"] });
      void qc.invalidateQueries({ queryKey: ["cardAutonomy"] });
      void qc.invalidateQueries({ queryKey: ["cardAuditLog"] });
    },
  });

  const driftMutation = useMutation({
    mutationFn: (cardId: string) => orbitApi.evaluateCardDrift(cardId),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["workerCards"] });
      void qc.invalidateQueries({ queryKey: ["cardAutonomy"] });
      void qc.invalidateQueries({ queryKey: ["cardAuditLog"] });
    },
  });

  const revokeMutation = useMutation({
    mutationFn: (cardId: string) =>
      orbitApi.revokeWorkerCard(cardId, "revoked from Web Ops Console"),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["workerCards"] });
      void qc.invalidateQueries({ queryKey: ["cardAutonomy"] });
    },
  });

  const triggerMutation = useMutation({
    mutationFn: (scheduleId: string) => orbitApi.triggerCardSchedule(scheduleId),
    onSuccess: (data) => {
      setLastTrigger(data);
      void qc.invalidateQueries({ queryKey: ["cardSchedules"] });
    },
  });

  const selectedCard = cards.find(
    (c) => String(c.card_id ?? "") === selectedCardId,
  );
  const byRisk =
    ((autonomyQuery.data?.by_risk as Array<Record<string, unknown>> | undefined) ??
      []);
  const auditEntries = auditQuery.data?.entries ?? [];

  const actionError =
    decideMutation.error ??
    driftMutation.error ??
    revokeMutation.error ??
    triggerMutation.error;

  return (
    <div className="space-y-5 p-6 text-[#F1F5F9]">
      {actionError && (
        <div
          role="alert"
          className="rounded-lg border border-[#EF4444]/40 bg-[#EF4444]/10 px-3.5 py-2.5 text-xs text-[#FCA5A5]"
        >
          Action failed:{" "}
          {actionError instanceof Error
            ? actionError.message
            : String(actionError)}
        </div>
      )}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="flex items-center gap-2 text-xl font-semibold text-white">
            <ShieldCheck className="h-5 w-5 text-[#3B82F6]" />
            Worker Cards &amp; Earned Autonomy
          </h1>
          <p className="mt-1 text-xs text-[#94A3B8]">
            Content-addressed Worker Cards, 3-plane Gatekeeper promotion queue,
            policy-guarded schedules, and append-only trust audit trail.
          </p>
        </div>
      </div>

      <div className="flex gap-2 border-b border-[#1F2633]">
        <button
          type="button"
          onClick={() => setTab("inspector")}
          className={`border-b-2 px-3 py-2 text-xs font-medium ${
            tab === "inspector"
              ? "border-[#3B82F6] text-white"
              : "border-transparent text-[#94A3B8] hover:text-white"
          }`}
        >
          Worker Card Inspector ({cards.length})
        </button>
        <button
          type="button"
          onClick={() => setTab("queue")}
          className={`border-b-2 px-3 py-2 text-xs font-medium ${
            tab === "queue"
              ? "border-[#3B82F6] text-white"
              : "border-transparent text-[#94A3B8] hover:text-white"
          }`}
        >
          Gate Approval Queue{" "}
          {pendingCount > 0 && (
            <span className="ml-1 rounded-full bg-[#3B82F6]/20 px-1.5 py-0.5 font-mono text-[10px] text-[#60A5FA]">
              {pendingCount} pending
            </span>
          )}
        </button>
        <button
          type="button"
          onClick={() => setTab("schedules")}
          className={`border-b-2 px-3 py-2 text-xs font-medium ${
            tab === "schedules"
              ? "border-[#3B82F6] text-white"
              : "border-transparent text-[#94A3B8] hover:text-white"
          }`}
        >
          Schedules &amp; Audit Trail ({schedules.length})
        </button>
      </div>

      {tab === "inspector" && (
        <div className="grid gap-4 lg:grid-cols-3">
          <div className="space-y-2">
            {cards.length === 0 ? (
              <div className="rounded-lg border border-[#1F2633] bg-[#0D1017] p-4 text-xs text-[#64748B]">
                No Worker Cards registered yet.
              </div>
            ) : (
              cards.map((c) => {
                const cid = String(c.card_id ?? "");
                const active = cid === selectedCardId;
                return (
                  <button
                    key={cid}
                    type="button"
                    onClick={() => setSelectedCardId(cid)}
                    className={`w-full rounded-lg border p-3 text-left text-xs transition ${
                      active
                        ? "border-[#3B82F6] bg-[#3B82F6]/10"
                        : "border-[#1F2633] bg-[#0D1017] hover:border-[#2C3547]"
                    }`}
                  >
                    <div className="flex items-center justify-between">
                      <span className="font-semibold text-white">
                        {String(c.slug ?? "—")} v{String(c.version_seq ?? 1)}
                      </span>
                      <span className="font-mono text-[10px] uppercase text-[#94A3B8]">
                        {String(c.status ?? "active")}
                      </span>
                    </div>
                    <div className="mt-1 truncate font-mono text-[10px] text-[#64748B]">
                      {String(c.card_digest ?? "").slice(0, 20)}... ·{" "}
                      {String(c.model_pin ?? "")}
                    </div>
                  </button>
                );
              })
            )}
          </div>

          <div className="space-y-4 rounded-lg border border-[#1F2633] bg-[#0D1017] p-4 text-xs lg:col-span-2">
            {!selectedCard ? (
              <p className="text-[#64748B]">Select a Worker Card to inspect.</p>
            ) : (
              <>
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h2 className="text-sm font-semibold text-white">
                      {String(selectedCard.slug)} (v
                      {String(selectedCard.version_seq)})
                    </h2>
                    <div className="mt-0.5 font-mono text-[11px] text-[#94A3B8]">
                      card_digest: {String(selectedCard.card_digest ?? "")}
                    </div>
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      onClick={() => driftMutation.mutate(selectedCardId)}
                      className="inline-flex items-center gap-1 rounded border border-[#2C3547] bg-[#161B26] px-2.5 py-1 text-[11px] hover:bg-[#1E2534]"
                    >
                      <RefreshCw className="h-3 w-3" />
                      Evaluate Drift
                    </button>
                    <button
                      type="button"
                      onClick={() => setShowA2a((v) => !v)}
                      className="rounded border border-[#2C3547] bg-[#161B26] px-2.5 py-1 text-[11px] hover:bg-[#1E2534]"
                    >
                      {showA2a ? "Hide A2A JSON" : "A2A JSON"}
                    </button>
                    <button
                      type="button"
                      onClick={() => revokeMutation.mutate(selectedCardId)}
                      className="rounded border border-[#EF4444]/40 bg-[#EF4444]/10 px-2.5 py-1 text-[11px] text-[#FCA5A5] hover:bg-[#EF4444]/20"
                    >
                      Revoke Card
                    </button>
                  </div>
                </div>

                <div className="grid gap-2 sm:grid-cols-3">
                  <div className="rounded border border-[#1F2633] bg-[#11151E] p-2.5">
                    <div className="text-[10px] text-[#64748B]">Model Pin</div>
                    <div className="mt-0.5 font-mono text-white">
                      {String(selectedCard.model_pin ?? "—")}
                    </div>
                  </div>
                  <div className="rounded border border-[#1F2633] bg-[#11151E] p-2.5">
                    <div className="text-[10px] text-[#64748B]">
                      Max Budget (NanoUsd)
                    </div>
                    <div className="mt-0.5 font-mono text-white">
                      {String(selectedCard.max_budget_nano_usd ?? 0)}
                    </div>
                  </div>
                  <div className="rounded border border-[#1F2633] bg-[#11151E] p-2.5">
                    <div className="text-[10px] text-[#64748B]">
                      Governance Stage
                    </div>
                    <div className="mt-0.5 font-mono text-white">
                      {String(autonomyQuery.data?.stage ?? "stage_a_baseline")}
                    </div>
                  </div>
                </div>

                <div>
                  <h3 className="mb-2 font-semibold uppercase tracking-wider text-[#94A3B8]">
                    Trust Tiers &amp; Wilson 95% LCB by Risk Class
                  </h3>
                  <div className="space-y-1.5">
                    {Object.entries(
                      (selectedCard.trust_states_by_risk as Record<
                        string,
                        string
                      >) ?? {},
                    ).map(([risk, tier]) => {
                      const stats = byRisk.find(
                        (r) => String(r.action_risk_class) === risk,
                      );
                      const lcb =
                        typeof stats?.wilson_lcb_95 === "number"
                          ? stats.wilson_lcb_95.toFixed(3)
                          : "0.000";
                      return (
                        <div
                          key={risk}
                          className="flex flex-wrap items-center justify-between gap-2 rounded border border-[#1F2633] bg-[#11151E] px-3 py-2"
                        >
                          <span className="font-mono text-white">{risk}</span>
                          <TrustTierBadge tier={tier} riskClass={risk} />
                          <span className="font-mono text-[10px] text-[#94A3B8]">
                            n={String(stats?.sample_count ?? 0)} · LCB95={lcb}
                          </span>
                        </div>
                      );
                    })}
                  </div>
                </div>

                <div>
                  <h3 className="mb-1.5 font-semibold uppercase tracking-wider text-[#94A3B8]">
                    Compiled Capabilities
                  </h3>
                  <pre className="max-h-40 overflow-auto rounded border border-[#1F2633] bg-[#0B0D12] p-2.5 font-mono text-[11px] text-[#CBD5E1]">
                    {JSON.stringify(
                      selectedCard.compiled_capabilities ?? [],
                      null,
                      2,
                    )}
                  </pre>
                </div>

                {showA2a && (
                  <div>
                    <h3 className="mb-1.5 font-semibold uppercase tracking-wider text-[#94A3B8]">
                      A2A Discovery JSON
                    </h3>
                    <pre className="max-h-48 overflow-auto rounded border border-[#1F2633] bg-[#0B0D12] p-2.5 font-mono text-[11px] text-[#CBD5E1]">
                      {JSON.stringify(a2aQuery.data ?? {}, null, 2)}
                    </pre>
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      )}

      {tab === "queue" && (
        <div className="space-y-3 text-xs">
          <input
            type="text"
            value={reviewNote}
            onChange={(e) => setReviewNote(e.target.value)}
            placeholder="Optional reviewer note for approve / reject..."
            className="w-full max-w-md rounded border border-[#2C3547] bg-[#11151E] px-3 py-1.5 text-white"
          />
          {promotions.length === 0 ? (
            <div className="rounded-lg border border-[#1F2633] bg-[#0D1017] p-4 text-[#64748B]">
              No promotion requests in queue.
            </div>
          ) : (
            promotions.map((p) => {
              const id = String(p.request_id ?? "");
              const risk = String(p.action_risk_class ?? "");
              const toTier = String(p.to_tier ?? "");
              const blockedIrrev =
                risk === "irreversible_wide" && toTier === "scheduled";
              const snap =
                (p.eligibility_snapshot as Record<string, unknown>) ?? {};
              return (
                <div
                  key={id}
                  className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[#1F2633] bg-[#0D1017] p-3.5"
                >
                  <div className="space-y-1">
                    <div className="font-mono text-white">
                      {risk} · {String(p.from_tier)} → {toTier} (
                      {String(p.status)})
                    </div>
                    <div className="font-mono text-[10px] text-[#64748B]">
                      digest: {String(p.card_digest ?? "").slice(0, 16)}... ·
                      stage: {String(p.stage)} · n=
                      {String(snap.sample_count ?? 0)} · LCB95=
                      {typeof snap.wilson_lcb_95 === "number"
                        ? snap.wilson_lcb_95.toFixed(3)
                        : "0.000"}
                    </div>
                  </div>
                  {p.status === "pending" && (
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        disabled={blockedIrrev}
                        onClick={() =>
                          decideMutation.mutate({ id, approve: true })
                        }
                        className="rounded bg-[#10B981] px-3 py-1 font-semibold text-black hover:bg-[#34D399] disabled:cursor-not-allowed disabled:opacity-40"
                      >
                        Approve
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          decideMutation.mutate({ id, approve: false })
                        }
                        className="rounded border border-[#EF4444]/40 bg-[#EF4444]/10 px-3 py-1 font-semibold text-[#FCA5A5] hover:bg-[#EF4444]/20"
                      >
                        Reject
                      </button>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      )}

      {tab === "schedules" && (
        <div className="space-y-4 text-xs">
          {lastTrigger && (
            <div className="rounded-lg border border-[#2C3547] bg-[#11151E] p-3 font-mono text-[11px]">
              Last trigger: dispatched={String(lastTrigger.dispatched)}{" "}
              {lastTrigger.audit_probe === true && "· AUDIT_PROBE "}
              {Boolean(lastTrigger.blocked_code) &&
                `· BLOCKED (${String(lastTrigger.blocked_code)})`}
            </div>
          )}

          <div className="space-y-2">
            <h2 className="font-semibold uppercase tracking-wider text-[#94A3B8]">
              Policy-Guarded Schedules
            </h2>
            {schedules.length === 0 ? (
              <p className="text-[#64748B]">No schedules configured.</p>
            ) : (
              schedules.map((s) => {
                const sid = String(s.schedule_id ?? "");
                return (
                  <div
                    key={sid}
                    className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[#1F2633] bg-[#0D1017] p-3"
                  >
                    <div className="font-mono">
                      <div className="text-white">
                        {sid.slice(0, 8)} · {String(s.action_risk_class)} ·
                        run_seq={String(s.run_seq ?? 0)}
                      </div>
                      <div className="text-[10px] text-[#64748B]">
                        pinned: {String(s.pinned_card_digest ?? "").slice(0, 16)}
                        ... · probe: {String(s.audit_probe_bps ?? 1000)} bps
                      </div>
                    </div>
                    <button
                      type="button"
                      disabled={triggerMutation.isPending}
                      onClick={() => triggerMutation.mutate(sid)}
                      className="inline-flex items-center gap-1 rounded bg-[#3B82F6] px-3 py-1 font-semibold text-white hover:bg-[#2563EB] disabled:cursor-not-allowed disabled:opacity-50"
                    >
                      <Play className="h-3 w-3" />
                      {triggerMutation.isPending &&
                      triggerMutation.variables === sid
                        ? "Triggering..."
                        : "Trigger Now"}
                    </button>
                  </div>
                );
              })
            )}
          </div>

          <div className="space-y-2">
            <h2 className="font-semibold uppercase tracking-wider text-[#94A3B8]">
              Append-Only Trust-Tier Audit Log
            </h2>
            {auditEntries.length === 0 ? (
              <p className="text-[#64748B]">
                No trust-tier transitions recorded for selected card.
              </p>
            ) : (
              auditEntries.map((a) => {
                const isFault =
                  a.trigger_kind === "zero_tolerance_fault" ||
                  a.trigger_kind === "cusum_drift";
                return (
                  <div
                    key={String(a.audit_id)}
                    className={`rounded-lg border p-3 font-mono text-[11px] ${
                      isFault
                        ? "border-[#EF4444]/40 bg-[#EF4444]/10 text-[#FCA5A5]"
                        : "border-[#1F2633] bg-[#0D1017] text-[#CBD5E1]"
                    }`}
                  >
                    <div className="flex items-center gap-2 font-semibold text-white">
                      {isFault && <AlertTriangle className="h-3.5 w-3.5" />}
                      {String(a.trigger_kind)} · {String(a.from_tier)} →{" "}
                      {String(a.to_tier)}
                    </div>
                    <div className="mt-1">
                      risk={String(a.action_risk_class)} · actor=
                      {String(a.actor)} · reason={String(a.reason)}
                    </div>
                    {Boolean(a.evidence_window_reset_at) && (
                      <div className="mt-0.5 text-[10px] text-[#FBBF24]">
                        evidence_window_reset_at:{" "}
                        {String(a.evidence_window_reset_at)}
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </div>
      )}
    </div>
  );
}
