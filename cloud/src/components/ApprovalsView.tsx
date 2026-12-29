import React, { useEffect, useMemo, useState } from "react";
import {
  Check,
  CheckCircle2,
  Copy,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
} from "lucide-react";
import { ConfirmActionModal } from "./ConfirmActionModal";

export interface PendingEffectItem {
  effect_id: string;
  task_id: string;
  attempt_epoch: number;
  status: string;
  idempotency_key: string;
  updated_at: string;
}

export interface PendingPlanItem {
  plan_id: string;
  goal?: string;
  steps?: unknown[];
  estimated_nano_usd?: number;
}

export interface QuarantinedToolItem {
  tool_id?: string;
  name?: string;
  manifest_sha256?: string;
  status?: string;
}

export interface PendingApprovalsData {
  outcome_unknown_effects?: PendingEffectItem[];
  pending_plans?: PendingPlanItem[];
  quarantined_tools?: QuarantinedToolItem[];
}

interface ApprovalsViewProps {
  data: PendingApprovalsData | null;
  loading: boolean;
  error: string | null;
  onRefresh: () => void;
  onResolveEffect: (
    effectId: string,
    resolvedStatus: "succeeded" | "failed_safe",
  ) => Promise<void>;
  onApprovePlan: (planId: string, approved: boolean) => Promise<void>;
  onApproveToolPin: (toolId: string, pinnedDefinitionDigest: string) => Promise<void>;
  onOpenRuns: () => void;
  onOpenGuardrails: () => void;
}

type FilterType = "all" | "effects" | "plans" | "tools";

const FILTER_TABS: ReadonlyArray<{ id: FilterType; label: string }> = [
  { id: "all", label: "All" },
  { id: "effects", label: "Side effects" },
  { id: "plans", label: "Plans" },
  { id: "tools", label: "MCP tools" },
];

type PendingConfirm =
  | {
      kind: "effect";
      id: string;
      target: "succeeded" | "failed_safe";
    }
  | {
      kind: "plan";
      id: string;
      approved: boolean;
      goal?: string;
    }
  | {
      kind: "tool";
      toolId: string;
      name: string;
      sha256?: string;
    };

function formatRelativeAge(iso?: string): string | null {
  if (!iso) return null;
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return null;
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return `${diffSec}s ago`;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  return `${Math.floor(diffHr / 24)}d ago`;
}

export const ApprovalsView: React.FC<ApprovalsViewProps> = ({
  data,
  loading,
  error,
  onRefresh,
  onResolveEffect,
  onApprovePlan,
  onApproveToolPin,
  onOpenRuns,
  onOpenGuardrails,
}) => {
  const [filterType, setFilterType] = useState<FilterType>(() => {
    if (typeof window !== "undefined") {
      const t = new URLSearchParams(window.location.search).get("type");
      if (t === "effects" || t === "plans" || t === "tools" || t === "all") return t;
    }
    return "all";
  });
  const [search, setSearch] = useState("");
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [pendingConfirm, setPendingConfirm] = useState<PendingConfirm | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [actionMsg, setActionMsg] = useState<string | null>(null);
  const [actionErr, setActionErr] = useState<string | null>(null);
  const [lastUpdatedAt, setLastUpdatedAt] = useState<Date>(() => new Date());

  useEffect(() => {
    if (data && !loading) setLastUpdatedAt(new Date());
  }, [data, loading]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      const url = new URL(window.location.href);
      if (filterType === "all") url.searchParams.delete("type");
      else url.searchParams.set("type", filterType);
      window.history.replaceState({}, "", url.toString());
    } catch {
      // ignore history errors
    }
  }, [filterType]);

  const effects = data?.outcome_unknown_effects ?? [];
  const plans = data?.pending_plans ?? [];
  const tools = data?.quarantined_tools ?? [];
  const totalPending = effects.length + plans.length + tools.length;

  const q = search.trim().toLowerCase();

  const filteredEffects = useMemo(() => {
    if (filterType !== "all" && filterType !== "effects") return [];
    if (!q) return effects;
    return effects.filter((e) =>
      `${e.effect_id} ${e.task_id} ${e.idempotency_key} ${e.status}`.toLowerCase().includes(q),
    );
  }, [effects, filterType, q]);

  const filteredPlans = useMemo(() => {
    if (filterType !== "all" && filterType !== "plans") return [];
    if (!q) return plans;
    return plans.filter((p) =>
      `${p.plan_id} ${p.goal ?? ""}`.toLowerCase().includes(q),
    );
  }, [plans, filterType, q]);

  const filteredTools = useMemo(() => {
    if (filterType !== "all" && filterType !== "tools") return [];
    if (!q) return tools;
    return tools.filter((t) =>
      `${t.name ?? ""} ${t.tool_id ?? ""} ${t.manifest_sha256 ?? ""}`.toLowerCase().includes(q),
    );
  }, [tools, filterType, q]);

  const filteredCount = filteredEffects.length + filteredPlans.length + filteredTools.length;

  const counts: Record<FilterType, number> = {
    all: totalPending,
    effects: effects.length,
    plans: plans.length,
    tools: tools.length,
  };

  const copyText = async (id: string, value: string) => {
    if (!navigator.clipboard?.writeText) return;
    try {
      await navigator.clipboard.writeText(value);
      setCopiedId(id);
      window.setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1500);
    } catch {
      // silent
    }
  };

  const handleConfirm = async () => {
    if (!pendingConfirm || busyId !== null) return;
    setActionMsg(null);
    setActionErr(null);

    if (pendingConfirm.kind === "effect") {
      setBusyId(pendingConfirm.id);
      try {
        await onResolveEffect(pendingConfirm.id, pendingConfirm.target);
        setActionMsg(
          pendingConfirm.target === "succeeded"
            ? `Effect ${pendingConfirm.id} confirmed as already executed — task can resume without retrying.`
            : `Effect ${pendingConfirm.id} marked safe to retry.`,
        );
        setPendingConfirm(null);
      } catch (e) {
        setActionErr(e instanceof Error ? e.message : "Failed to resolve side effect");
      } finally {
        setBusyId(null);
      }
      return;
    }

    if (pendingConfirm.kind === "plan") {
      setBusyId(pendingConfirm.id);
      try {
        await onApprovePlan(pendingConfirm.id, pendingConfirm.approved);
        setActionMsg(
          pendingConfirm.approved
            ? `Approved execution plan ${pendingConfirm.id}.`
            : `Rejected execution plan ${pendingConfirm.id}.`,
        );
        setPendingConfirm(null);
      } catch (e) {
        setActionErr(e instanceof Error ? e.message : "Failed to update execution plan");
      } finally {
        setBusyId(null);
      }
      return;
    }

    setBusyId(pendingConfirm.toolId);
    try {
      await onApproveToolPin(pendingConfirm.toolId, pendingConfirm.sha256 ?? "");
      setActionMsg(`Approved new SHA-256 pin for ${pendingConfirm.name}.`);
      setPendingConfirm(null);
    } catch (e) {
      setActionErr(e instanceof Error ? e.message : "Failed to approve MCP tool pin");
    } finally {
      setBusyId(null);
    }
  };

  const handleFilterKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const idx = FILTER_TABS.findIndex((t) => t.id === filterType);
    if (e.key === "ArrowRight") {
      e.preventDefault();
      setFilterType(FILTER_TABS[(idx + 1) % FILTER_TABS.length].id);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      setFilterType(FILTER_TABS[(idx - 1 + FILTER_TABS.length) % FILTER_TABS.length].id);
    } else if (e.key === "Home") {
      e.preventDefault();
      setFilterType(FILTER_TABS[0].id);
    } else if (e.key === "End") {
      e.preventDefault();
      setFilterType(FILTER_TABS[FILTER_TABS.length - 1].id);
    }
  };

  const modalCopy = (() => {
    if (!pendingConfirm) return null;
    if (pendingConfirm.kind === "effect") {
      if (pendingConfirm.target === "succeeded") {
        return {
          title: "Confirm external effect already succeeded?",
          impacts: [
            `Marks effect ${pendingConfirm.id} as succeeded in the durable ledger`,
            "Lets the agent resume from the next step without calling the external API again",
          ],
          safeNote: "Use this only after verifying on the target provider that the action completed.",
          confirmLabel: "Confirm succeeded",
        };
      }
      return {
        title: "Mark external effect safe to retry?",
        impacts: [
          `Marks effect ${pendingConfirm.id} as failed_safe`,
          "Authorizes ORBIT to re-execute the external action on the next attempt",
        ],
        safeNote: "Only choose this if you confirmed the remote mutation did NOT occur.",
        confirmLabel: "Approve safe retry",
      };
    }
    if (pendingConfirm.kind === "plan") {
      return {
        title: pendingConfirm.approved
          ? "Approve execution plan?"
          : "Reject execution plan?",
        impacts: [
          pendingConfirm.approved
            ? `Authorizes execution of plan ${pendingConfirm.id}`
            : `Stops execution plan ${pendingConfirm.id} and keeps the workflow halted`,
        ],
        confirmLabel: pendingConfirm.approved ? "Approve plan" : "Reject plan",
      };
    }
    return {
      title: `Approve new pin for ${pendingConfirm.name}?`,
      impacts: [
        `Updates the trusted SHA-256 manifest pin for ${pendingConfirm.name}`,
        "Unquarantines this MCP tool for future agent calls",
      ],
      safeNote: pendingConfirm.sha256 ? `New hash: ${pendingConfirm.sha256}` : undefined,
      confirmLabel: "Approve new pin",
    };
  })();

  return (
    <div style={{ display: "grid", gap: 20 }}>
      {loading && data && (
        <div
          aria-hidden="true"
          style={{
            height: 2,
            width: "100%",
            borderRadius: 999,
            background: "linear-gradient(90deg, transparent, var(--accent-emerald-bright), transparent)",
            opacity: 0.75,
          }}
        />
      )}

      {/* Editorial Header */}
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-end", gap: 12, flexWrap: "wrap" }}>
        <div>
          <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
            <h1
              style={{
                margin: 0,
                fontFamily: "var(--font-serif)",
                fontSize: "clamp(1.75rem, 2.8vw, 2.15rem)",
                fontWeight: 600,
                letterSpacing: "-0.02em",
                lineHeight: 1.1,
                color: "var(--ink-primary)",
              }}
            >
              Approvals
            </h1>
            <span
              className="mono"
              style={{
                fontSize: 11.5,
                fontWeight: 600,
                padding: "2px 9px",
                borderRadius: 999,
                fontVariantNumeric: "tabular-nums",
                background: totalPending > 0 ? "var(--status-warn-bg)" : "var(--bg-inset)",
                border: `1px solid ${totalPending > 0 ? "var(--status-warn-border, rgba(245, 158, 11, 0.35))" : "var(--border-hairline)"}`,
                color: totalPending > 0 ? "var(--status-warn)" : "var(--ink-muted)",
              }}
            >
              {totalPending} pending
            </span>
          </div>
          <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
            Review paused OUTCOME_UNKNOWN side effects, execution plans, and drifted MCP tool pins before agents proceed.
          </p>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
          <span
            className="mono"
            title={lastUpdatedAt.toLocaleString()}
            style={{ fontSize: 11.5, color: "var(--ink-muted)", fontVariantNumeric: "tabular-nums" }}
          >
            {loading ? "Syncing…" : "Updated just now"}
          </span>
          <button
            type="button"
            className="dash-seg-btn"
            style={{
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              gap: 6,
              minWidth: 106,
              minHeight: 34,
              padding: "0 12px",
              border: "1px solid var(--border-hairline)",
              background: "var(--bg-surface)",
              borderRadius: 7,
            }}
            disabled={loading}
            onClick={onRefresh}
          >
            <RefreshCw size={13} aria-hidden="true" />
            <span>{loading ? "Syncing…" : "Refresh"}</span>
          </button>
        </div>
      </div>

      {/* Live Announcements & Errors */}
      <div aria-live="polite" style={{ display: actionMsg || actionErr || error ? "grid" : "none", gap: 8 }}>
        {actionMsg && (
          <div className="console-banner-ok" style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
            <span>{actionMsg}</span>
            <button type="button" className="proj-inline-link" style={{ fontSize: 12 }} onClick={onOpenRuns}>
              View in Live runs
            </button>
          </div>
        )}
        {(actionErr || error) && (
          <div role="alert" className="console-banner-err" style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
            <span>{actionErr || error}</span>
            <button type="button" className="btn" style={{ minHeight: 28, fontSize: 12 }} onClick={onRefresh}>
              Retry
            </button>
          </div>
        )}
      </div>

      {/* Filter & Search Bar (only shown when queue has items) */}
      {totalPending > 0 && (
        <div style={{ display: "flex", gap: 10, justifyContent: "space-between", alignItems: "center", flexWrap: "wrap" }}>
          <div
            className="dash-seg-group"
            role="tablist"
            aria-label="Filter approvals by category"
            onKeyDown={handleFilterKeyDown}
          >
            {FILTER_TABS.map((t) => (
              <button
                key={t.id}
                type="button"
                role="tab"
                aria-selected={filterType === t.id}
                className={`dash-seg-btn ${filterType === t.id ? "is-active" : ""}`}
                onClick={() => setFilterType(t.id)}
              >
                <span>{t.label}</span>{" "}
                <span className="mono" style={{ opacity: 0.72, fontSize: 11, fontVariantNumeric: "tabular-nums" }}>
                  {counts[t.id]}
                </span>
              </button>
            ))}
          </div>

          <input
            type="search"
            aria-label="Filter pending approvals"
            className="input mono"
            placeholder="Filter by ID, tool, task, or goal…"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            style={{ maxWidth: 290, minHeight: 34, fontSize: 12.5, padding: "0 10px" }}
          />
        </div>
      )}

      {/* Loading Skeleton (initial load only) */}
      {loading && !data ? (
        <div style={{ display: "grid", gap: 12 }} aria-busy="true">
          <span className="sr-only">Loading pending approvals…</span>
          {[1, 2, 3].map((i) => (
            <div key={i} className="dash-skel" style={{ height: 128, borderRadius: 12 }} />
          ))}
        </div>
      ) : totalPending === 0 ? (
        <section
          className="acct-card"
          style={{ padding: "32px 26px", display: "grid", gap: 18 }}
        >
          <div style={{ display: "grid", gap: 8 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 10, color: "var(--status-ok)", fontWeight: 600, fontSize: 15.5 }}>
              <CheckCircle2 size={18} strokeWidth={1.75} aria-hidden="true" />
              <span>All clear — no actions waiting for approval</span>
            </div>
            <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-secondary)", maxWidth: "60ch", lineHeight: 1.55 }}>
              ORBIT automatically pauses agents here whenever a crashed external side effect enters OUTCOME_UNKNOWN, a plan requires human sign-off, or an MCP tool schema drifts.
            </p>
          </div>

          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(200px, 1fr))",
              gap: 16,
              paddingTop: 14,
              borderTop: "1px solid var(--border-hairline)",
              fontSize: 12.5,
            }}
          >
            <div>
              <div style={{ fontWeight: 600, color: "var(--ink-primary)" }}>OUTCOME_UNKNOWN crash fencing</div>
              <div style={{ color: "var(--ink-muted)", marginTop: 2 }}>Blocks blind duplicate retries until verified.</div>
            </div>
            <div>
              <div style={{ fontWeight: 600, color: "var(--ink-primary)" }}>Plan sign-off gates</div>
              <div style={{ color: "var(--ink-muted)", marginTop: 2 }}>Human approval before high-impact DAG runs.</div>
            </div>
            <div>
              <div style={{ fontWeight: 600, color: "var(--ink-primary)" }}>MCP drift quarantine</div>
              <div style={{ color: "var(--ink-muted)", marginTop: 2 }}>Pauses tools whose SHA-256 manifest changed.</div>
            </div>
          </div>

          <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
            <button type="button" className="btn" style={{ minHeight: 34, fontSize: 13 }} onClick={onOpenRuns}>
              View live runs
            </button>
            <button type="button" className="btn" style={{ minHeight: 34, fontSize: 13 }} onClick={onOpenGuardrails}>
              Review guardrails
            </button>
          </div>
        </section>
      ) : filteredCount === 0 ? (
        <section className="acct-card" style={{ padding: "24px 22px", display: "grid", gap: 10, justifyItems: "start" }}>
          <div style={{ fontSize: 14.5, fontWeight: 600, color: "var(--ink-primary)" }}>
            No pending approvals match this filter
          </div>
          <button
            type="button"
            className="btn"
            style={{ minHeight: 32, fontSize: 12.5 }}
            onClick={() => {
              setFilterType("all");
              setSearch("");
            }}
          >
            Reset filters
          </button>
        </section>
      ) : (
        <div style={{ display: "grid", gap: 14 }}>
          {/* Side Effects */}
          {filteredEffects.map((eff) => {
            const age = formatRelativeAge(eff.updated_at);
            return (
              <article
                key={eff.effect_id}
                className="acct-card"
                style={{ padding: "18px 20px", display: "grid", gap: 12 }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 10, flexWrap: "wrap" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <span
                      className="mono"
                      style={{
                        fontSize: 11,
                        fontWeight: 600,
                        padding: "2px 8px",
                        borderRadius: 999,
                        background: "var(--status-warn-bg)",
                        border: "1px solid var(--status-warn-border, rgba(245, 158, 11, 0.35))",
                        color: "var(--status-warn)",
                      }}
                    >
                      OUTCOME_UNKNOWN
                    </span>
                    <h2 className="mono" style={{ margin: 0, fontSize: 14, fontWeight: 600, color: "var(--ink-primary)" }}>
                      {eff.effect_id}
                    </h2>
                    <button
                      type="button"
                      aria-label={`Copy effect ID ${eff.effect_id}`}
                      onClick={() => void copyText(eff.effect_id, eff.effect_id)}
                      style={{ background: "transparent", border: 0, color: "var(--ink-muted)", cursor: "pointer", padding: 2 }}
                    >
                      {copiedId === eff.effect_id ? <Check size={12} color="var(--status-ok)" /> : <Copy size={12} />}
                    </button>
                  </div>
                  {age && (
                    <span className="mono" title={eff.updated_at} style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>
                      {age}
                    </span>
                  )}
                </div>

                <p style={{ margin: 0, fontSize: 13, color: "var(--ink-secondary)", lineHeight: 1.5, maxWidth: "70ch" }}>
                  Worker lost heartbeat while this external effect was IN_FLIGHT. Verify on the external provider whether the action already completed before choosing an outcome — blind retries are blocked.
                </p>

                <div className="mono" style={{ display: "flex", gap: 14, flexWrap: "wrap", fontSize: 12, color: "var(--ink-muted)" }}>
                  <span>Task: {eff.task_id}</span>
                  <span>Epoch: {eff.attempt_epoch}</span>
                  <span>Idempotency key: {eff.idempotency_key}</span>
                </div>

                <details>
                  <summary className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)", cursor: "pointer" }}>
                    Inspect payload &amp; details
                  </summary>
                  <pre
                    className="mono"
                    style={{
                      margin: "8px 0 0",
                      padding: 10,
                      borderRadius: 8,
                      background: "var(--bg-code)",
                      border: "1px solid var(--bg-code-border)",
                      color: "var(--bg-code-ink)",
                      fontSize: 11.5,
                      overflowX: "auto",
                    }}
                  >
                    {JSON.stringify(eff, null, 2)}
                  </pre>
                </details>

                <div style={{ display: "flex", gap: 8, flexWrap: "wrap", paddingTop: 4 }}>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busyId !== null}
                    style={{ minHeight: 34, fontSize: 12.5 }}
                    onClick={() =>
                      setPendingConfirm({ kind: "effect", id: eff.effect_id, target: "succeeded" })
                    }
                  >
                    Confirm succeeded
                  </button>
                  <button
                    type="button"
                    className="btn"
                    disabled={busyId !== null}
                    style={{ minHeight: 34, fontSize: 12.5 }}
                    onClick={() =>
                      setPendingConfirm({ kind: "effect", id: eff.effect_id, target: "failed_safe" })
                    }
                  >
                    Allow safe retry
                  </button>
                </div>
              </article>
            );
          })}

          {/* Pending Plans */}
          {filteredPlans.map((p) => (
            <article
              key={p.plan_id}
              className="acct-card"
              style={{ padding: "18px 20px", display: "grid", gap: 12 }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <span
                  className="mono"
                  style={{
                    fontSize: 11,
                    fontWeight: 600,
                    padding: "2px 8px",
                    borderRadius: 999,
                    background: "var(--status-ok-bg, rgba(16, 185, 129, 0.12))",
                    border: "1px solid var(--status-ok-border, rgba(16, 185, 129, 0.3))",
                    color: "var(--status-ok)",
                  }}
                >
                  Execution plan
                </span>
                <h2 style={{ margin: 0, fontSize: 14.5, fontWeight: 600, color: "var(--ink-primary)" }}>
                  {p.goal || "Proposed workflow execution plan"}
                </h2>
              </div>

              <div className="mono" style={{ display: "flex", gap: 14, flexWrap: "wrap", fontSize: 12, color: "var(--ink-muted)" }}>
                <span>Plan: {p.plan_id}</span>
                <span>Steps: {p.steps?.length ?? 0}</span>
                <span>Est. cost: ${((p.estimated_nano_usd ?? 0) / 1_000_000_000).toFixed(4)}</span>
              </div>

              <details>
                <summary className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)", cursor: "pointer" }}>
                  Inspect payload &amp; details
                </summary>
                <pre
                  className="mono"
                  style={{
                    margin: "8px 0 0",
                    padding: 10,
                    borderRadius: 8,
                    background: "var(--bg-code)",
                    border: "1px solid var(--bg-code-border)",
                    color: "var(--bg-code-ink)",
                    fontSize: 11.5,
                    overflowX: "auto",
                  }}
                >
                  {JSON.stringify(p, null, 2)}
                </pre>
              </details>

              <div style={{ display: "flex", gap: 8, flexWrap: "wrap", paddingTop: 4 }}>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={busyId !== null}
                  style={{ minHeight: 34, fontSize: 12.5 }}
                  onClick={() =>
                    setPendingConfirm({ kind: "plan", id: p.plan_id, approved: true, goal: p.goal })
                  }
                >
                  Approve plan
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={busyId !== null}
                  style={{ minHeight: 34, fontSize: 12.5, borderColor: "var(--status-danger-border)", color: "var(--status-danger)" }}
                  onClick={() =>
                    setPendingConfirm({ kind: "plan", id: p.plan_id, approved: false, goal: p.goal })
                  }
                >
                  Reject plan
                </button>
              </div>
            </article>
          ))}

          {/* Quarantined MCP Tools */}
          {filteredTools.map((t, i) => {
            const tName = t.name || t.tool_id || `tool_${i}`;
            return (
              <article
                key={tName}
                className="acct-card"
                style={{ padding: "18px 20px", display: "grid", gap: 12 }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <span
                    className="mono"
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 4,
                      fontSize: 11,
                      fontWeight: 600,
                      padding: "2px 8px",
                      borderRadius: 999,
                      background: "var(--status-danger-bg)",
                      border: "1px solid var(--status-danger-border)",
                      color: "var(--status-danger)",
                    }}
                  >
                    <ShieldAlert size={11} aria-hidden="true" />
                    Policy / Drift gate
                  </span>
                  <h2 className="mono" style={{ margin: 0, fontSize: 14, fontWeight: 600, color: "var(--ink-primary)" }}>
                    {tName}
                  </h2>
                </div>

                <div className="mono" style={{ fontSize: 12, color: "var(--ink-muted)", wordBreak: "break-all" }}>
                  SHA-256: {t.manifest_sha256 || "schema drift detected"}
                </div>

                <div style={{ display: "flex", gap: 8, flexWrap: "wrap", paddingTop: 4 }}>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busyId !== null}
                    style={{ minHeight: 34, fontSize: 12.5 }}
                    onClick={() =>
                      setPendingConfirm({
                        kind: "tool",
                        toolId: t.tool_id || tName,
                        name: tName,
                        sha256: t.manifest_sha256,
                      })
                    }
                  >
                    <ShieldCheck size={13} aria-hidden="true" />
                    Approve new pin
                  </button>
                </div>
              </article>
            );
          })}
        </div>
      )}

      <ConfirmActionModal
        open={pendingConfirm !== null && modalCopy !== null}
        title={modalCopy?.title ?? ""}
        impacts={modalCopy?.impacts ?? []}
        safeNote={modalCopy?.safeNote}
        confirmLabel={modalCopy?.confirmLabel ?? "Confirm"}
        busy={busyId !== null}
        onCancel={() => {
          if (busyId === null) setPendingConfirm(null);
        }}
        onConfirm={handleConfirm}
      />
    </div>
  );
};
