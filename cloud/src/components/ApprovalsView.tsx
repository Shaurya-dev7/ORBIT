import React, { useState } from "react";
import { CheckCircle2, RefreshCw, ShieldAlert } from "lucide-react";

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
  onApproveToolPin: (toolName: string) => Promise<void>;
  onOpenRuns: () => void;
  onOpenGuardrails: () => void;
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
  const [confirmEffect, setConfirmEffect] = useState<{
    id: string;
    target: "succeeded" | "failed_safe";
  } | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [actionMsg, setActionMsg] = useState<string | null>(null);
  const [actionErr, setActionErr] = useState<string | null>(null);

  const effects = data?.outcome_unknown_effects ?? [];
  const plans = data?.pending_plans ?? [];
  const tools = data?.quarantined_tools ?? [];
  const totalPending = effects.length + plans.length + tools.length;

  const runAction = async (id: string, label: string, fn: () => Promise<void>) => {
    setBusyId(id);
    setActionMsg(null);
    setActionErr(null);
    try {
      await fn();
      setConfirmEffect(null);
      setActionMsg(label);
    } catch (e) {
      setActionErr(e instanceof Error ? e.message : "Approval action failed");
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div style={{ display: "grid", gap: 20 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-end", gap: 12, flexWrap: "wrap" }}>
        <div>
          <h1 style={{ margin: 0, fontSize: "1.55rem", fontWeight: 650, letterSpacing: "-0.02em", color: "var(--ink-primary)" }}>
            Approvals
          </h1>
          <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
            Resolve uncertain external side effects, pending execution plans, and drifted MCP tool pins.
          </p>
        </div>
        <button
          type="button"
          className="dash-seg-btn"
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 6,
            minHeight: 34,
            padding: "0 12px",
            border: "1px solid var(--border-hairline)",
            background: "var(--bg-surface)",
            borderRadius: 7,
          }}
          disabled={loading}
          onClick={onRefresh}
        >
          <RefreshCw size={13} className={loading ? "is-spinning" : ""} aria-hidden="true" />
          <span>{loading ? "Refreshing…" : "Refresh"}</span>
        </button>
      </div>

      <div aria-live="polite" style={{ display: actionMsg || actionErr || error ? "block" : "none" }}>
        {actionMsg && <div className="console-banner-ok">{actionMsg}</div>}
        {(actionErr || error) && (
          <div role="alert" className="console-banner-err">
            {actionErr || error}
          </div>
        )}
      </div>

      {totalPending === 0 && !loading ? (
        <section className="acct-card" style={{ padding: "28px 22px", display: "grid", gap: 12 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 10, color: "var(--status-ok)", fontWeight: 600 }}>
            <CheckCircle2 size={18} strokeWidth={1.6} aria-hidden="true" />
            <span>No pending human-in-the-loop approvals</span>
          </div>
          <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-muted)", maxWidth: "56ch", lineHeight: 1.55 }}>
            All external side effects are reconciled, and no execution plans or MCP tool pins are awaiting review.
          </p>
          <div style={{ display: "flex", gap: 10, flexWrap: "wrap", marginTop: 4 }}>
            <button type="button" className="btn" style={{ minHeight: 34, fontSize: 13 }} onClick={onOpenRuns}>
              View live runs
            </button>
            <button type="button" className="btn" style={{ minHeight: 34, fontSize: 13 }} onClick={onOpenGuardrails}>
              Configure guardrails
            </button>
          </div>
        </section>
      ) : null}

      {effects.length > 0 && (
        <section className="acct-card" aria-label="Uncertain Side Effects">
          <div className="acct-card-header">
            <h2 className="acct-card-title">UNCERTAIN SIDE EFFECTS (OUTCOME_UNKNOWN)</h2>
            <span className="acct-nav-badge mono">{effects.length}</span>
          </div>
          <div className="acct-kv-list">
            {effects.map((eff) => {
              const isConfirming = confirmEffect?.id === eff.effect_id;
              return (
                <div key={eff.effect_id} className="acct-kv-row">
                  <div className="acct-kv-label">
                    <span className="mono" style={{ color: "var(--accent-brand)" }}>
                      {eff.effect_id}
                    </span>
                  </div>
                  <div className="acct-kv-value" style={{ gap: 10 }}>
                    <div style={{ display: "flex", gap: 12, flexWrap: "wrap", fontSize: 12.5, color: "var(--ink-muted)" }}>
                      <span className="mono">task: {eff.task_id}</span>
                      <span className="mono">epoch: {eff.attempt_epoch}</span>
                      <span className="mono">key: {eff.idempotency_key}</span>
                    </div>
                    {isConfirming ? (
                      <div
                        style={{
                          padding: "10px 12px",
                          borderRadius: 8,
                          background: "rgba(229, 169, 92, 0.10)",
                          border: "1px solid rgba(229, 169, 92, 0.35)",
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 10,
                          flexWrap: "wrap",
                        }}
                      >
                        <span style={{ fontSize: 13, color: "var(--ink-primary)" }}>
                          {confirmEffect.target === "succeeded"
                            ? "Confirm this external mutation already succeeded on the target system?"
                            : "Mark safe to re-execute? Only choose if the remote mutation did NOT occur."}
                        </span>
                        <div style={{ display: "flex", gap: 8 }}>
                          <button
                            type="button"
                            className="acct-hairline-btn"
                            onClick={() => setConfirmEffect(null)}
                          >
                            CANCEL
                          </button>
                          <button
                            type="button"
                            className="acct-solid-btn"
                            disabled={busyId !== null}
                            onClick={() =>
                              void runAction(
                                eff.effect_id,
                                `Resolved ${eff.effect_id} as ${confirmEffect.target}`,
                                () => onResolveEffect(eff.effect_id, confirmEffect.target),
                              )
                            }
                          >
                            {busyId === eff.effect_id ? "SAVING..." : "CONFIRM"}
                          </button>
                        </div>
                      </div>
                    ) : (
                      <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                        <button
                          type="button"
                          className="acct-solid-btn"
                          onClick={() =>
                            setConfirmEffect({ id: eff.effect_id, target: "succeeded" })
                          }
                        >
                          CONFIRM ALREADY EXECUTED
                        </button>
                        <button
                          type="button"
                          className="acct-hairline-btn"
                          onClick={() =>
                            setConfirmEffect({ id: eff.effect_id, target: "failed_safe" })
                          }
                        >
                          APPROVE SAFE RETRY
                        </button>
                      </div>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      )}

      {plans.length > 0 && (
        <section className="acct-card" aria-label="Pending Execution Plans">
          <div className="acct-card-header">
            <h2 className="acct-card-title">PENDING EXECUTION PLANS</h2>
            <span className="acct-nav-badge mono">{plans.length}</span>
          </div>
          <div className="acct-kv-list">
            {plans.map((p) => (
              <div key={p.plan_id} className="acct-kv-row">
                <div className="acct-kv-label mono">{p.plan_id}</div>
                <div className="acct-kv-value" style={{ gap: 10 }}>
                  <div style={{ fontSize: 14, color: "var(--ink-primary)" }}>
                    {p.goal || "Proposed workflow execution plan"}
                  </div>
                  <div className="mono" style={{ fontSize: 12, color: "var(--ink-muted)" }}>
                    Steps: {p.steps?.length ?? 0} · Est. cost: $
                    {((p.estimated_nano_usd ?? 0) / 1_000_000_000).toFixed(4)}
                  </div>
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                    <button
                      type="button"
                      className="acct-solid-btn"
                      disabled={busyId === p.plan_id}
                      onClick={() =>
                        void runAction(p.plan_id, `Approved plan ${p.plan_id}`, () =>
                          onApprovePlan(p.plan_id, true),
                        )
                      }
                    >
                      APPROVE PLAN
                    </button>
                    <button
                      type="button"
                      className="acct-hairline-btn"
                      disabled={busyId === p.plan_id}
                      onClick={() =>
                        void runAction(p.plan_id, `Rejected plan ${p.plan_id}`, () =>
                          onApprovePlan(p.plan_id, false),
                        )
                      }
                    >
                      REJECT PLAN
                    </button>
                  </div>
                </div>
              </div>
            ))}
          </div>
        </section>
      )}

      {tools.length > 0 && (
        <section className="acct-card" aria-label="Quarantined MCP Tools">
          <div className="acct-card-header">
            <h2 className="acct-card-title">QUARANTINED MCP TOOLS</h2>
            <span className="acct-nav-badge mono">{tools.length}</span>
          </div>
          <div className="acct-kv-list">
            {tools.map((t, i) => {
              const tName = t.name || t.tool_id || `tool_${i}`;
              return (
                <div key={tName} className="acct-kv-row">
                  <div className="acct-kv-label mono">
                    <ShieldAlert size={13} color="var(--accent-brand)" aria-hidden="true" /> {tName}
                  </div>
                  <div className="acct-kv-value" style={{ gap: 10 }}>
                    <div className="mono" style={{ fontSize: 12, color: "var(--ink-muted)" }}>
                      SHA-256: {t.manifest_sha256 || "schema drift detected"}
                    </div>
                    <button
                      type="button"
                      className="acct-solid-btn"
                      style={{ width: "fit-content" }}
                      disabled={busyId === tName}
                      onClick={() =>
                        void runAction(tName, `Approved new pin for ${tName}`, () =>
                          onApproveToolPin(tName),
                        )
                      }
                    >
                      APPROVE NEW PIN
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      )}
    </div>
  );
};
