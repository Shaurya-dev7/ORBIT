import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Check,
  Copy,
  FileBadge2,
  Play,
  RefreshCw,
  Search,
  ShieldAlert,
  ShieldCheck,
  X,
} from "lucide-react";
import { orbitApi } from "../api/client";
import { TrustTierBadge } from "../components/TrustTierBadge";

type TabId = "inspector" | "queue" | "schedules";
type StatusFilter = "all" | "active" | "revoked";

function formatNanoUsd(nano: unknown): string {
  const n = typeof nano === "number" ? nano : Number(nano ?? 0);
  if (!Number.isFinite(n) || n <= 0) return "$0.00";
  const usd = n / 1_000_000_000;
  return usd < 0.01 ? `${Math.round(n).toLocaleString()} nUSD` : `$${usd.toFixed(2)}`;
}

export default function WorkerCardsPage() {
  const qc = useQueryClient();
  const [tab, setTab] = useState<TabId>("inspector");
  const [selectedCardId, setSelectedCardId] = useState<string>("");
  const [searchQuery, setSearchQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [showAllCaps, setShowAllCaps] = useState(false);
  const [showA2a, setShowA2a] = useState(false);
  const [confirmRevoke, setConfirmRevoke] = useState(false);
  const [revokeReason, setRevokeReason] = useState("");
  const [notesByReq, setNotesByReq] = useState<Record<string, string>>({});
  const [lastTrigger, setLastTrigger] = useState<Record<string, unknown> | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const cardsQuery = useQuery({
    queryKey: ["workerCards"],
    queryFn: () => orbitApi.listWorkerCards(),
  });
  const cards = cardsQuery.data?.worker_cards ?? [];

  const filteredCards = cards.filter((c) => {
    const st = String(c.status ?? "active").toLowerCase();
    if (statusFilter !== "all" && st !== statusFilter) return false;
    const q = searchQuery.trim().toLowerCase();
    if (!q) return true;
    return (
      String(c.slug ?? "").toLowerCase().includes(q) ||
      String(c.card_digest ?? "").toLowerCase().includes(q) ||
      String(c.model_pin ?? "").toLowerCase().includes(q)
    );
  });

  useEffect(() => {
    if (!selectedCardId && cards.length > 0) {
      setSelectedCardId(String(cards[0].card_id ?? ""));
    }
  }, [cards, selectedCardId]);

  useEffect(() => {
    setShowA2a(false);
    setShowAllCaps(false);
    setConfirmRevoke(false);
    setRevokeReason("");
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
    mutationFn: ({ id, approve, note }: { id: string; approve: boolean; note: string }) =>
      orbitApi.decideTrustPromotion(id, approve, note),
    onSuccess: (_data, vars) => {
      setNotesByReq((prev) => {
        const next = { ...prev };
        delete next[vars.id];
        return next;
      });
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
    mutationFn: ({ cardId, reason }: { cardId: string; reason: string }) =>
      orbitApi.revokeWorkerCard(cardId, reason),
    onSuccess: () => {
      setConfirmRevoke(false);
      setRevokeReason("");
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

  async function copyText(key: string, value: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedKey(key);
      setTimeout(() => {
        setCopiedKey((cur) => (cur === key ? null : cur));
      }, 1800);
    } catch {
      // Clipboard API unavailable
    }
  }

  const selectedCard = cards.find(
    (c) => String(c.card_id ?? "") === selectedCardId,
  );
  const compiledCaps = Array.isArray(selectedCard?.compiled_capabilities)
    ? (selectedCard!.compiled_capabilities as Array<Record<string, unknown>>)
    : [];
  const visibleCaps = showAllCaps ? compiledCaps : compiledCaps.slice(0, 6);
  const hiddenCapCount = Math.max(0, compiledCaps.length - visibleCaps.length);
  const byRisk =
    (autonomyQuery.data?.by_risk as Array<Record<string, unknown>> | undefined) ?? [];
  const auditEntries = auditQuery.data?.entries ?? [];

  const actionError =
    decideMutation.error ??
    driftMutation.error ??
    revokeMutation.error ??
    triggerMutation.error;

  const manifestObj = selectedCard?.manifest as Record<string, unknown> | undefined;
  const maxSteps = manifestObj?.max_steps ?? selectedCard?.max_steps;

  return (
    <div className="space-y-6">
      <div aria-live="polite" className="sr-only">
        {copiedKey ? "Copied to clipboard" : ""}
      </div>

      {/* Unified Header */}
      <div className="border-b border-[#1F2633] pb-5">
        <h1 className="flex items-center gap-2 text-xl font-semibold tracking-tight text-white">
          <FileBadge2 className="h-5 w-5 text-[#60A5FA]" strokeWidth={1.5} aria-hidden="true" />
          Worker cards &amp; earned autonomy
        </h1>
        <p className="mt-1 text-xs text-[#94A3B8]">
          Content-addressed Worker Cards, 3-plane Gatekeeper promotion queue,
          policy-guarded schedules, and append-only trust audit trail.
        </p>
      </div>

      {/* Inline Error Banner */}
      {actionError && (
        <div
          role="alert"
          className="flex items-start gap-2 rounded-md border border-[#EF4444]/40 bg-[#EF4444]/10 px-4 py-3 text-xs text-[#FCA5A5]"
        >
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" strokeWidth={1.5} />
          <span>
            Action failed:{" "}
            {actionError instanceof Error
              ? actionError.message
              : String(actionError)}
          </span>
        </div>
      )}

      {/* Segmented Tab Bar */}
      <div
        role="tablist"
        aria-label="Worker card management views"
        className="flex flex-wrap gap-1 border-b border-[#1F2633]"
      >
        <button
          type="button"
          role="tab"
          aria-selected={tab === "inspector"}
          onClick={() => setTab("inspector")}
          className={`min-h-10 border-b-2 px-3 py-2 text-xs font-medium transition-colors ${
            tab === "inspector"
              ? "border-[#3B82F6] text-white"
              : "border-transparent text-[#94A3B8] hover:text-white"
          }`}
        >
          Worker Card Inspector ({cards.length})
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "queue"}
          onClick={() => setTab("queue")}
          className={`inline-flex min-h-10 items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition-colors ${
            tab === "queue"
              ? "border-[#3B82F6] text-white"
              : "border-transparent text-[#94A3B8] hover:text-white"
          }`}
        >
          Gate Approval Queue
          {pendingCount > 0 && (
            <span className="rounded-full border border-[#3B82F6]/35 bg-[#3B82F6]/15 px-1.5 py-0.5 font-mono text-[10px] text-[#93C5FD] tabular-nums">
              {pendingCount} pending
            </span>
          )}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "schedules"}
          onClick={() => setTab("schedules")}
          className={`min-h-10 border-b-2 px-3 py-2 text-xs font-medium transition-colors ${
            tab === "schedules"
              ? "border-[#3B82F6] text-white"
              : "border-transparent text-[#94A3B8] hover:text-white"
          }`}
        >
          Schedules &amp; Audit Trail ({schedules.length})
        </button>
      </div>

      {/* Tab 1: Card Inspector */}
      {tab === "inspector" && (
        <div className="grid gap-6 lg:grid-cols-3">
          {/* Left Master List */}
          <div className="min-w-0 space-y-3">
            <div className="flex items-center gap-2 rounded-md border border-[#1F2633] bg-[#0D1017] px-2.5 py-1.5">
              <Search className="h-3.5 w-3.5 shrink-0 text-[#8A99B0]" strokeWidth={1.5} />
              <input
                type="search"
                aria-label="Filter worker cards"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder="Search slug, digest, model…"
                className="w-full bg-transparent text-xs text-white placeholder-[#8A99B0] focus:outline-none"
              />
              {searchQuery && (
                <button
                  type="button"
                  aria-label="Clear search"
                  onClick={() => setSearchQuery("")}
                  className="text-[#8A99B0] hover:text-white"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              )}
            </div>

            <div className="flex gap-1 text-[11px]">
              {(["all", "active", "revoked"] as const).map((f) => (
                <button
                  key={f}
                  type="button"
                  aria-pressed={statusFilter === f}
                  onClick={() => setStatusFilter(f)}
                  className={`rounded border px-2 py-0.5 capitalize ${
                    statusFilter === f
                      ? "border-[#3B82F6] bg-[#3B82F6]/15 text-white"
                      : "border-[#1F2633] bg-[#0D1017] text-[#94A3B8] hover:text-white"
                  }`}
                >
                  {f}
                </button>
              ))}
            </div>

            <div className="space-y-2">
              {cardsQuery.isLoading ? (
                <div className="h-20 animate-pulse rounded-md border border-[#1F2633] bg-[#0D1017]" />
              ) : filteredCards.length === 0 ? (
                <div className="rounded-md border border-[#1F2633] bg-[#0D1017] p-4 text-xs text-[#94A3B8]">
                  No worker cards match the current filter.
                </div>
              ) : (
                filteredCards.map((c) => {
                  const id = String(c.card_id ?? "");
                  const active = id === selectedCardId;
                  const status = String(c.status ?? "active").toLowerCase();
                  return (
                    <button
                      key={id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => setSelectedCardId(id)}
                      className={`w-full rounded-md border p-3 text-left text-xs transition-colors ${
                        active
                          ? "border-[#3B82F6] bg-[#11151E]"
                          : "border-[#1F2633] bg-[#0D1017] hover:border-[#334155]"
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate font-semibold text-white">
                          {String(c.slug ?? "card")} v{String(c.version_seq ?? 1)}
                        </span>
                        <span
                          className={`rounded border px-1.5 py-0.5 font-mono text-[10px] uppercase ${
                            status === "revoked"
                              ? "border-[#EF4444]/40 bg-[#EF4444]/10 text-[#FCA5A5]"
                              : "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]"
                          }`}
                        >
                          {status}
                        </span>
                      </div>
                      <div className="mt-1 truncate font-mono text-[11px] text-[#8A99B0] tabular-nums">
                        {String(c.card_digest ?? "").slice(0, 16)} ·{" "}
                        {String(c.model_pin ?? "—")}
                      </div>
                    </button>
                  );
                })
              )}
            </div>
          </div>

          {/* Right Detail Panel */}
          <div className="min-w-0 divide-y divide-[#1F2633] rounded-md border border-[#1F2633] bg-[#0D1017] text-xs lg:col-span-2">
            {!selectedCard ? (
              <div className="p-6 text-[#94A3B8]">
                Select a worker card to inspect its compiled kernel policy and
                trust matrix.
              </div>
            ) : (
              <>
                <div className="space-y-4 p-5">
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0 flex-1">
                      <h2 className="text-base font-semibold text-white">
                        {String(selectedCard.slug)} (v{String(selectedCard.version_seq)})
                      </h2>
                      <div className="mt-1 flex min-w-0 items-start gap-1.5 font-mono text-[11px] text-[#8A99B0]">
                        <span className="min-w-0 flex-1 break-all tabular-nums">
                          card_digest: {String(selectedCard.card_digest ?? "")}
                        </span>
                        <button
                          type="button"
                          aria-label="Copy card digest"
                          onClick={() =>
                            void copyText("digest", String(selectedCard.card_digest ?? ""))
                          }
                          className="shrink-0 rounded p-0.5 text-[#94A3B8] hover:bg-[#161B26] hover:text-white"
                        >
                          {copiedKey === "digest" ? (
                            <Check className="h-3 w-3 text-[#34D399]" />
                          ) : (
                            <Copy className="h-3 w-3" />
                          )}
                        </button>
                      </div>
                    </div>
                    <div className="flex flex-wrap gap-2">
                      <button
                        type="button"
                        disabled={driftMutation.isPending}
                        onClick={() => driftMutation.mutate(selectedCardId)}
                        className="inline-flex min-h-8 items-center gap-1.5 rounded-md border border-[#2C3547] bg-[#161B26] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#1E2534] disabled:cursor-not-allowed disabled:opacity-50"
                      >
                        <RefreshCw
                          className={`h-3 w-3 ${driftMutation.isPending ? "animate-spin" : ""}`}
                          strokeWidth={1.5}
                        />
                        {driftMutation.isPending ? "Evaluating..." : "Evaluate Drift"}
                      </button>
                      <button
                        type="button"
                        onClick={() => setShowA2a((v) => !v)}
                        className="min-h-8 rounded-md border border-[#2C3547] bg-[#161B26] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#1E2534]"
                      >
                        {showA2a ? "Hide A2A JSON" : "A2A JSON"}
                      </button>
                      {String(selectedCard.status) !== "revoked" && (
                        <button
                          type="button"
                          onClick={() => setConfirmRevoke((v) => !v)}
                          className="min-h-8 rounded-md border border-[#EF4444]/40 bg-[#EF4444]/10 px-2.5 py-1 text-[11px] font-medium text-[#FCA5A5] hover:bg-[#EF4444]/20"
                        >
                          Revoke Card
                        </button>
                      )}
                    </div>
                  </div>

                  {confirmRevoke && (
                    <div className="space-y-2.5 rounded-md border border-[#EF4444]/50 bg-[#EF4444]/10 p-3.5 text-[#FCA5A5]">
                      <div className="font-semibold text-white">
                        Confirm card revocation
                      </div>
                      <p>
                        Revoking permanently blocks new task dispatches and
                        invalidates scheduled runs pinned to this digest.
                      </p>
                      <div className="flex flex-wrap items-center gap-2">
                        <input
                          type="text"
                          aria-label="Revocation reason"
                          value={revokeReason}
                          onChange={(e) => setRevokeReason(e.target.value)}
                          placeholder="Required revocation reason…"
                          className="min-w-52 flex-1 rounded-md border border-[#EF4444]/40 bg-[#0B0D12] px-2.5 py-1.5 text-white placeholder-[#8A99B0]"
                        />
                        <button
                          type="button"
                          disabled={!revokeReason.trim() || revokeMutation.isPending}
                          onClick={() =>
                            revokeMutation.mutate({
                              cardId: selectedCardId,
                              reason: revokeReason.trim(),
                            })
                          }
                          className="rounded-md bg-[#EF4444] px-3 py-1.5 font-semibold text-white hover:bg-[#DC2626] disabled:cursor-not-allowed disabled:opacity-40"
                        >
                          {revokeMutation.isPending ? "Revoking..." : "Confirm Revoke"}
                        </button>
                        <button
                          type="button"
                          onClick={() => {
                            setConfirmRevoke(false);
                            setRevokeReason("");
                          }}
                          className="rounded-md border border-[#334155] px-2.5 py-1.5 text-[#CBD5E1] hover:text-white"
                        >
                          Cancel
                        </button>
                      </div>
                    </div>
                  )}

                  <dl className="grid gap-4 pt-1 sm:grid-cols-3">
                    <div>
                      <dt className="text-[11px] text-[#94A3B8]">Model pin</dt>
                      <dd className="mt-0.5 truncate font-mono text-white">
                        {String(selectedCard.model_pin ?? "—")}
                      </dd>
                    </div>
                    <div>
                      <dt className="text-[11px] text-[#94A3B8]">Max budget</dt>
                      <dd className="mt-0.5 font-mono text-white tabular-nums">
                        {formatNanoUsd(selectedCard.max_budget_nano_usd)}
                        {maxSteps !== undefined && (
                          <span className="ml-2 text-[#8A99B0]">
                            · {String(maxSteps)} steps
                          </span>
                        )}
                      </dd>
                    </div>
                    <div>
                      <dt className="text-[11px] text-[#94A3B8]">Governance stage</dt>
                      <dd className="mt-0.5 font-mono text-white">
                        {autonomyQuery.isLoading
                          ? "—"
                          : String(autonomyQuery.data?.stage ?? "stage_a_baseline")}
                      </dd>
                    </div>
                  </dl>
                </div>

                {/* Per-Risk Trust Matrix */}
                <div className="space-y-3 p-5">
                  <h3 className="text-xs font-semibold text-white">
                    Trust tiers &amp; Wilson 95% LCB by risk class
                  </h3>
                  <div className="divide-y divide-[#1F2633]">
                    {Object.entries(
                      (selectedCard.trust_states_by_risk as Record<string, string>) ?? {},
                    ).map(([risk, tier]) => {
                      const stats = byRisk.find(
                        (r) => String(r.action_risk_class) === risk,
                      );
                      const lcbNum =
                        typeof stats?.wilson_lcb_95 === "number"
                          ? stats.wilson_lcb_95
                          : 0;
                      const pct = Math.max(0, Math.min(100, Math.round(lcbNum * 100)));
                      return (
                        <div
                          key={risk}
                          className="flex flex-wrap items-center justify-between gap-3 py-2.5"
                        >
                          <div className="flex flex-wrap items-center gap-2.5">
                            <span className="min-w-36 font-mono text-white">{risk}</span>
                            <TrustTierBadge tier={tier} riskClass={risk} />
                          </div>
                          <div className="flex items-center gap-3 font-mono text-[11px] text-[#94A3B8] tabular-nums">
                            <div
                              className="hidden h-1.5 w-20 overflow-hidden rounded-full bg-[#161B26] sm:block"
                              aria-hidden="true"
                            >
                              <div
                                className="h-full bg-[#3B82F6]"
                                style={{ width: `${pct}%` }}
                              />
                            </div>
                            <span>
                              n={String(stats?.sample_count ?? 0)} · LCB95=
                              {lcbNum.toFixed(3)}
                            </span>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>

                {/* Compiled Capabilities */}
                <div className="space-y-2.5 p-5">
                  <h3 className="text-xs font-semibold text-white">
                    Compiled kernel capabilities ({compiledCaps.length})
                  </h3>
                  {compiledCaps.length === 0 ? (
                    <p className="text-[#94A3B8]">Default-deny (zero capabilities).</p>
                  ) : (
                    <div className="flex flex-wrap gap-1.5">
                      {visibleCaps.map((cap, idx) => {
                        const kind = String(cap.kind ?? cap.type ?? "cap");
                        const serverTool =
                          cap.server && cap.tool
                            ? `${String(cap.server)}.${String(cap.tool)}`
                            : cap.tool_name
                              ? String(cap.tool_name)
                              : "";
                        const target =
                          serverTool ||
                          cap.path_prefix ||
                          cap.model ||
                          cap.host ||
                          cap.namespace ||
                          cap.scope ||
                          "";
                        const label = target
                          ? `${kind}:${String(target)}`
                          : kind;
                        return (
                          <span
                            key={idx}
                            className="break-all rounded border border-[#1F2633] bg-[#11151E] px-2 py-0.5 font-mono text-[11px] text-[#CBD5E1]"
                          >
                            {label}
                          </span>
                        );
                      })}
                      {hiddenCapCount > 0 && (
                        <button
                          type="button"
                          onClick={() => setShowAllCaps(true)}
                          className="rounded border border-[#2C3547] bg-[#161B26] px-2 py-0.5 font-mono text-[11px] text-[#93C5FD] hover:text-white"
                        >
                          +{hiddenCapCount} more
                        </button>
                      )}
                    </div>
                  )}
                </div>

                {/* Collapsible A2A Discovery JSON */}
                {showA2a && (
                  <div className="space-y-2 p-5">
                    <div className="flex items-center justify-between">
                      <h3 className="text-xs font-semibold text-white">
                        A2A discovery JSON
                      </h3>
                      <button
                        type="button"
                        onClick={() =>
                          void copyText("a2a", JSON.stringify(a2aQuery.data ?? {}, null, 2))
                        }
                        className="inline-flex items-center gap-1 rounded border border-[#2C3547] px-2 py-0.5 text-[11px] text-[#CBD5E1] hover:text-white"
                      >
                        {copiedKey === "a2a" ? (
                          <>
                            <Check className="h-3 w-3 text-[#34D399]" /> Copied
                          </>
                        ) : (
                          <>
                            <Copy className="h-3 w-3" /> Copy
                          </>
                        )}
                      </button>
                    </div>
                    <pre className="max-h-52 overflow-auto rounded-md border border-[#1F2633] bg-[#0B0D12] p-3 font-mono text-[11px] text-[#CBD5E1]">
                      {JSON.stringify(a2aQuery.data ?? {}, null, 2)}
                    </pre>
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      )}

      {/* Tab 2: Gate Approval Queue */}
      {tab === "queue" && (
        <div className="space-y-3 text-xs">
          {promotions.length === 0 ? (
            <div className="rounded-md border border-[#1F2633] bg-[#0D1017] p-6 text-[#94A3B8]">
              No trust-tier promotion requests in queue.
            </div>
          ) : (
            promotions.map((p) => {
              const id = String(p.request_id ?? "");
              const risk = String(p.action_risk_class ?? "");
              const toTier = String(p.to_tier ?? "");
              const blockedIrrev =
                risk === "irreversible_wide" && toTier === "scheduled";
              const snap = (p.eligibility_snapshot as Record<string, unknown>) ?? {};
              const noteVal = notesByReq[id] ?? "";
              return (
                <div
                  key={id}
                  className="space-y-3 rounded-md border border-[#1F2633] bg-[#0D1017] p-4"
                >
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="space-y-1">
                      <div className="flex flex-wrap items-center gap-2 font-mono text-white">
                        <span className="font-semibold">{risk}</span>
                        <span className="text-[#94A3B8]">
                          {String(p.from_tier)} to {toTier}
                        </span>
                        <span className="rounded border border-[#334155] bg-[#161B26] px-1.5 py-0.5 text-[10px] uppercase text-[#CBD5E1]">
                          {String(p.status)}
                        </span>
                      </div>
                      <div className="font-mono text-[11px] text-[#8A99B0] tabular-nums">
                        digest: {String(p.card_digest ?? "").slice(0, 16)} · stage:{" "}
                        {String(p.stage)} · n={String(snap.sample_count ?? 0)} ·
                        LCB95=
                        {typeof snap.wilson_lcb_95 === "number"
                          ? snap.wilson_lcb_95.toFixed(3)
                          : "0.000"}
                      </div>
                    </div>
                    {p.status === "pending" && (
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          disabled={blockedIrrev || decideMutation.isPending}
                          onClick={() =>
                            decideMutation.mutate({ id, approve: true, note: noteVal })
                          }
                          className="min-h-8 rounded-md bg-[#10B981] px-3 py-1 font-semibold text-[#04120C] hover:bg-[#34D399] disabled:cursor-not-allowed disabled:opacity-40"
                        >
                          Approve
                        </button>
                        <button
                          type="button"
                          disabled={decideMutation.isPending}
                          onClick={() =>
                            decideMutation.mutate({ id, approve: false, note: noteVal })
                          }
                          className="min-h-8 rounded-md border border-[#EF4444]/40 bg-[#EF4444]/10 px-3 py-1 font-semibold text-[#FCA5A5] hover:bg-[#EF4444]/20 disabled:cursor-not-allowed disabled:opacity-40"
                        >
                          Reject
                        </button>
                      </div>
                    )}
                  </div>
                  {p.status === "pending" && (
                    <input
                      type="text"
                      aria-label={`Reviewer note for ${id}`}
                      value={noteVal}
                      onChange={(e) =>
                        setNotesByReq((prev) => ({ ...prev, [id]: e.target.value }))
                      }
                      placeholder="Optional reviewer note for this decision…"
                      className="w-full max-w-lg rounded-md border border-[#2C3547] bg-[#11151E] px-3 py-1.5 text-white placeholder-[#8A99B0]"
                    />
                  )}
                  {blockedIrrev && (
                    <div className="text-[11px] text-[#FCD34D]">
                      Hard-capped: irreversible_wide can never be promoted to scheduled.
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      )}

      {/* Tab 3: Schedules & Audit Trail */}
      {tab === "schedules" && (
        <div className="space-y-6 text-xs">
          {lastTrigger && (
            <div className="flex flex-wrap items-center gap-2 rounded-md border border-[#2C3547] bg-[#11151E] p-3 font-mono text-[11px] text-[#CBD5E1]">
              <ShieldCheck className="h-4 w-4 text-[#34D399]" strokeWidth={1.5} />
              <span>Last trigger: dispatched={String(lastTrigger.dispatched)}</span>
              {lastTrigger.audit_probe === true && (
                <span className="rounded border border-[#F59E0B]/40 bg-[#F59E0B]/10 px-1.5 py-0.5 text-[10px] text-[#FCD34D]">
                  AUDIT_PROBE
                </span>
              )}
              {typeof lastTrigger.task_id === "string" && (
                <Link
                  to={`/tasks/${lastTrigger.task_id}`}
                  className="text-[#60A5FA] hover:underline"
                >
                  task: {lastTrigger.task_id.slice(0, 12)}
                </Link>
              )}
              {Boolean(lastTrigger.blocked_code) && (
                <span className="text-[#FCA5A5]">
                  BLOCKED ({String(lastTrigger.blocked_code)})
                </span>
              )}
            </div>
          )}

          <section className="space-y-2.5">
            <h2 className="text-xs font-semibold text-white">
              Policy-guarded schedules ({schedules.length})
            </h2>
            {schedules.length === 0 ? (
              <p className="text-[#94A3B8]">No schedules configured.</p>
            ) : (
              <div className="divide-y divide-[#1F2633] rounded-md border border-[#1F2633] bg-[#0D1017]">
                {schedules.map((s) => {
                  const sid = String(s.schedule_id ?? "");
                  const bps = Number(s.audit_probe_bps ?? 1000);
                  const probePct = (bps / 100).toFixed(0);
                  const isThisTriggering =
                    triggerMutation.isPending && triggerMutation.variables === sid;
                  const pinnedDigest = String(s.pinned_card_digest ?? "");
                  const matchingCard = cards.find(
                    (c) =>
                      String(c.card_id ?? "") === String(s.card_id ?? "") ||
                      (pinnedDigest && String(c.card_digest ?? "") === pinnedDigest),
                  );
                  const cardRevoked =
                    String(matchingCard?.status ?? "").toLowerCase() === "revoked";
                  return (
                    <div
                      key={sid}
                      className="flex flex-wrap items-center justify-between gap-3 p-4"
                    >
                      <div className="min-w-0 space-y-0.5 font-mono">
                        <div className="text-white tabular-nums">
                          {sid.slice(0, 8)} · {String(s.action_risk_class)} ·
                          run_seq={String(s.run_seq ?? 0)}
                        </div>
                        <div className="text-[11px] text-[#8A99B0] tabular-nums">
                          pinned: {pinnedDigest.slice(0, 16)} ·{" "}
                          {probePct}% probe ({bps} bps)
                        </div>
                        {cardRevoked && (
                          <div className="font-sans text-[11px] text-[#FCA5A5]">
                            Card revoked — dispatch blocked
                          </div>
                        )}
                      </div>
                      <button
                        type="button"
                        disabled={triggerMutation.isPending || cardRevoked}
                        onClick={() => triggerMutation.mutate(sid)}
                        className="inline-flex min-h-8 items-center gap-1.5 rounded-md bg-[#3B82F6] px-3 py-1.5 font-semibold text-white hover:bg-[#2563EB] disabled:cursor-not-allowed disabled:opacity-50"
                      >
                        <Play className="h-3 w-3" strokeWidth={1.5} aria-hidden="true" />
                        {isThisTriggering ? "Triggering..." : "Trigger Now"}
                      </button>
                    </div>
                  );
                })}
              </div>
            )}
          </section>

          <section className="space-y-2.5">
            <h2 className="text-xs font-semibold text-white">
              Append-only trust-tier audit log ({auditEntries.length})
            </h2>
            {auditEntries.length === 0 ? (
              <p className="text-[#94A3B8]">
                No trust-tier transitions recorded for selected card.
              </p>
            ) : (
              <div className="space-y-2">
                {auditEntries.map((a) => {
                  const kind = String(a.trigger_kind ?? "");
                  const isFault =
                    kind === "zero_tolerance_fault" || kind === "cusum_drift";
                  return (
                    <div
                      key={String(a.audit_id)}
                      className={`rounded-md border p-3.5 font-mono text-[11px] ${
                        isFault
                          ? "border-[#EF4444]/45 bg-[#EF4444]/10 text-[#FCA5A5]"
                          : "border-[#1F2633] bg-[#0D1017] text-[#CBD5E1]"
                      }`}
                    >
                      <div className="flex flex-wrap items-center gap-2 font-semibold text-white">
                        {isFault ? (
                          <ShieldAlert className="h-3.5 w-3.5 text-[#F87171]" strokeWidth={1.5} />
                        ) : (
                          <ShieldCheck className="h-3.5 w-3.5 text-[#34D399]" strokeWidth={1.5} />
                        )}
                        <span>{kind}</span>
                        <span className="text-[#94A3B8]">
                          {String(a.from_tier)} to {String(a.to_tier)}
                        </span>
                      </div>
                      <div className="mt-1">
                        risk={String(a.action_risk_class)} · actor=
                        {String(a.actor)} · reason={String(a.reason)}
                      </div>
                      {Boolean(a.evidence_window_reset_at) && (
                        <div className="mt-1 text-[11px] text-[#FCD34D] tabular-nums">
                          evidence_window_reset_at:{" "}
                          {String(a.evidence_window_reset_at)}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </div>
      )}
    </div>
  );
}
