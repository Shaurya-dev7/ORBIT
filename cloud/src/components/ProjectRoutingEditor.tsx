import React, { useState } from "react";
import { ChevronDown, ChevronRight, Plus, Trash2 } from "lucide-react";
import type { NamedProviderKey, RoleRouteTarget } from "../lib/consoleApi";
import { getProviderHealthMeta } from "../lib/providerHealth";

const ROLE_PRESETS = ["researcher", "coder", "triage", "verifier"] as const;

export interface RoleRouteDraftRow {
  role: string;
  provider_key_id: string;
  default_model: string;
}

export function roleRoutesToDraftRows(
  routes?: Record<string, RoleRouteTarget> | null,
): RoleRouteDraftRow[] {
  if (!routes) return [];
  return Object.entries(routes).map(([role, target]) => ({
    role,
    provider_key_id: target.provider_key_id ?? "",
    default_model: target.default_model ?? "",
  }));
}

export function draftRowsToRoleRoutes(
  rows: RoleRouteDraftRow[],
): Record<string, RoleRouteTarget> {
  const out: Record<string, RoleRouteTarget> = {};
  for (const row of rows) {
    const role = row.role.trim();
    const keyId = row.provider_key_id.trim();
    if (!role || !keyId) continue;
    const model = row.default_model.trim();
    out[role] = {
      provider_key_id: keyId,
      default_model: model || null,
      fallback_key_ids: [],
    };
  }
  return out;
}

export function validateRoleRouteRows(
  keyScope: "all" | "pin",
  pinnedKeyIds: string[],
  routingMode: "simple_auto_failover" | "advanced_role_routing",
  rows: RoleRouteDraftRow[],
): string | null {
  if (routingMode !== "advanced_role_routing") return null;
  if (keyScope === "pin") {
    const pinnedSet = new Set(pinnedKeyIds);
    for (const row of rows) {
      const role = row.role.trim();
      if (!role || !row.provider_key_id) continue;
      if (!pinnedSet.has(row.provider_key_id)) {
        return `Role "${role}" points to a key that is not pinned to this project.`;
      }
    }
  }
  return null;
}

export interface ProjectRoutingEditorProps {
  idPrefix: string;
  providerKeys: NamedProviderKey[];
  keyScope: "all" | "pin";
  onKeyScopeChange: (scope: "all" | "pin") => void;
  pinnedKeyIds: string[];
  onPinnedKeyIdsChange: (ids: string[]) => void;
  routingMode: "simple_auto_failover" | "advanced_role_routing";
  onRoutingModeChange: (mode: "simple_auto_failover" | "advanced_role_routing") => void;
  roleRows: RoleRouteDraftRow[];
  onRoleRowsChange: (rows: RoleRouteDraftRow[]) => void;
  allowModelOverride: boolean;
  onAllowModelOverrideChange: (val: boolean) => void;
  defaultExpanded?: boolean;
  validationError?: string | null;
}

export const ProjectRoutingEditor: React.FC<ProjectRoutingEditorProps> = ({
  idPrefix,
  providerKeys,
  keyScope,
  onKeyScopeChange,
  pinnedKeyIds,
  onPinnedKeyIdsChange,
  routingMode,
  onRoutingModeChange,
  roleRows,
  onRoleRowsChange,
  allowModelOverride,
  onAllowModelOverrideChange,
  defaultExpanded = false,
  validationError,
}) => {
  const [expanded, setExpanded] = useState(defaultExpanded);

  const selectableKeys =
    keyScope === "pin" && pinnedKeyIds.length > 0
      ? providerKeys.filter((k) => pinnedKeyIds.includes(k.key_id))
      : providerKeys;

  const pinnedSummary =
    keyScope === "pin"
      ? `${pinnedKeyIds.length} of ${providerKeys.length} keys pinned`
      : "All workspace keys";

  const addRoleRow = (presetRole = "") => {
    const existing = new Set(roleRows.map((r) => r.role.trim().toLowerCase()));
    if (presetRole && existing.has(presetRole.toLowerCase())) return;
    const defaultKey = selectableKeys[0]?.key_id ?? "";
    onRoleRowsChange([
      ...roleRows,
      { role: presetRole, provider_key_id: defaultKey, default_model: "" },
    ]);
  };

  return (
    <div
      style={{
        gridColumn: "1 / -1",
        borderRadius: "8px",
        border: "1px solid var(--border-hairline)",
        background: "var(--bg-inset)",
        overflow: "hidden",
      }}
    >
      <button
        type="button"
        onClick={() => setExpanded((v) => !v)}
        aria-expanded={expanded}
        style={{
          width: "100%",
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          gap: "0.6rem",
          padding: "0.6rem 0.85rem",
          background: "transparent",
          border: 0,
          color: "var(--ink-primary)",
          fontSize: "0.8rem",
          fontWeight: 600,
          cursor: "pointer",
          textAlign: "left",
        }}
      >
        <span style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem" }}>
          {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
          Advanced Routing &amp; Keys
        </span>
        <span className="mono" style={{ fontSize: "0.7rem", color: "var(--ink-muted)", fontWeight: 400 }}>
          {pinnedSummary} · {routingMode === "advanced_role_routing" ? "Role Routing" : "Auto-Failover"}
        </span>
      </button>

      {expanded && (
        <div
          style={{
            padding: "0.85rem",
            borderTop: "1px solid var(--border-hairline)",
            display: "flex",
            flexDirection: "column",
            gap: "0.9rem",
            fontSize: "0.78rem",
          }}
        >
          {/* N-of-M Key Pinning */}
          <div style={{ display: "flex", flexDirection: "column", gap: "0.45rem" }}>
            <div style={{ color: "#D1D5DB", fontWeight: 600 }}>Allowed Provider Keys</div>
            <div style={{ display: "flex", gap: "0.9rem", flexWrap: "wrap", alignItems: "center" }}>
              <label style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", cursor: "pointer" }}>
                <input
                  type="radio"
                  name={`${idPrefix}-key-scope`}
                  checked={keyScope === "all"}
                  onChange={() => onKeyScopeChange("all")}
                />
                Use all workspace keys
              </label>
              <label style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", cursor: "pointer" }}>
                <input
                  type="radio"
                  name={`${idPrefix}-key-scope`}
                  checked={keyScope === "pin"}
                  onChange={() => onKeyScopeChange("pin")}
                />
                Pin specific keys ({pinnedKeyIds.length} of {providerKeys.length})
              </label>
            </div>
            {keyScope === "pin" && (
              <div style={{ display: "flex", gap: "0.45rem", flexWrap: "wrap", marginTop: "0.15rem" }}>
                {providerKeys.length === 0 ? (
                  <span style={{ color: "var(--ink-muted)", fontSize: "0.75rem" }}>
                    Add an AI provider key first to pin keys to this project.
                  </span>
                ) : (
                  providerKeys.map((pk) => {
                    const checked = pinnedKeyIds.includes(pk.key_id);
                    const badge = getProviderHealthMeta(
                      pk.enabled,
                      pk.last_health_status,
                      null,
                      pk.last_health_http_status,
                    );
                    return (
                      <label
                        key={pk.key_id}
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: "0.4rem",
                          padding: "0.3rem 0.6rem",
                          borderRadius: "6px",
                          border: checked
                            ? "1px solid var(--accent-brand)"
                            : "1px solid var(--border-hairline)",
                          background: checked ? "rgba(229, 169, 92, 0.12)" : "var(--bg-surface)",
                          fontSize: "0.75rem",
                          cursor: "pointer",
                        }}
                      >
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={(e) => {
                            onPinnedKeyIdsChange(
                              e.target.checked
                                ? [...pinnedKeyIds, pk.key_id]
                                : pinnedKeyIds.filter((id) => id !== pk.key_id),
                            );
                          }}
                        />
                        <span style={{ color: "var(--ink-primary)", fontWeight: 500 }}>{pk.name}</span>
                        <span className="mono" style={{ color: "var(--ink-muted)" }}>
                          ({pk.provider})
                        </span>
                        <span
                          className="mono"
                          style={{
                            fontSize: "0.68rem",
                            padding: "0.08rem 0.35rem",
                            borderRadius: "999px",
                            color: badge.pillColor,
                            background: badge.pillBg,
                            border: `1px solid ${badge.pillBorder}`,
                          }}
                        >
                          {badge.label}
                        </span>
                      </label>
                    );
                  })
                )}
              </div>
            )}
          </div>

          {/* Allow Model Override (shown when keys are pinned) */}
          {keyScope === "pin" && (
            <label
              style={{
                display: "flex",
                alignItems: "flex-start",
                gap: "0.5rem",
                fontSize: "0.76rem",
                color: "#D1D5DB",
                cursor: "pointer",
              }}
              title="Keep OFF to prevent agents or prompt injections from routing calls to unpinned workspace keys."
            >
              <input
                type="checkbox"
                checked={allowModelOverride}
                onChange={(e) => onAllowModelOverrideChange(e.target.checked)}
                style={{ marginTop: 2 }}
              />
              <span>
                <strong>Allow Model Override</strong>
                <span style={{ display: "block", color: "var(--ink-muted)", fontSize: "0.72rem" }}>
                  Off by default so agents or prompt injections cannot bypass your pinned keys.
                </span>
              </span>
            </label>
          )}

          {/* Routing Mode Switch */}
          <div style={{ display: "flex", flexDirection: "column", gap: "0.45rem" }}>
            <div style={{ color: "#D1D5DB", fontWeight: 600 }}>Routing Mode</div>
            <div style={{ display: "flex", gap: "0.45rem", flexWrap: "wrap" }}>
              <button
                type="button"
                className="mono"
                onClick={() => onRoutingModeChange("simple_auto_failover")}
                style={{
                  padding: "0.35rem 0.7rem",
                  borderRadius: "6px",
                  fontSize: "0.74rem",
                  border:
                    routingMode === "simple_auto_failover"
                      ? "1px solid var(--accent-brand)"
                      : "1px solid var(--border-hairline)",
                  background:
                    routingMode === "simple_auto_failover"
                      ? "rgba(229, 169, 92, 0.16)"
                      : "var(--bg-surface)",
                  color: routingMode === "simple_auto_failover" ? "var(--ink-primary)" : "var(--ink-muted)",
                  cursor: "pointer",
                }}
              >
                Auto-Failover (Default)
              </button>
              <button
                type="button"
                className="mono"
                onClick={() => onRoutingModeChange("advanced_role_routing")}
                style={{
                  padding: "0.35rem 0.7rem",
                  borderRadius: "6px",
                  fontSize: "0.74rem",
                  border:
                    routingMode === "advanced_role_routing"
                      ? "1px solid var(--accent-brand)"
                      : "1px solid var(--border-hairline)",
                  background:
                    routingMode === "advanced_role_routing"
                      ? "rgba(229, 169, 92, 0.16)"
                      : "var(--bg-surface)",
                  color: routingMode === "advanced_role_routing" ? "var(--ink-primary)" : "var(--ink-muted)",
                  cursor: "pointer",
                }}
              >
                Role Routing
              </button>
            </div>
          </div>

          {/* Role Mapping Editor */}
          {routingMode === "advanced_role_routing" && (
            <div style={{ display: "flex", flexDirection: "column", gap: "0.55rem" }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.4rem" }}>
                <span style={{ color: "#D1D5DB", fontWeight: 600 }}>
                  Role Routes (<code className="mono">X-Orbit-Role</code>)
                </span>
                <div style={{ display: "flex", gap: "0.3rem", flexWrap: "wrap" }}>
                  {ROLE_PRESETS.map((preset) => (
                    <button
                      key={preset}
                      type="button"
                      className="mono"
                      onClick={() => addRoleRow(preset)}
                      style={{
                        padding: "0.18rem 0.45rem",
                        fontSize: "0.68rem",
                        borderRadius: "4px",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-surface)",
                        color: "#D1D5DB",
                        cursor: "pointer",
                      }}
                    >
                      + {preset}
                    </button>
                  ))}
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 26, padding: "0 0.5rem", fontSize: "0.7rem" }}
                    onClick={() => addRoleRow("")}
                  >
                    <Plus size={12} /> Custom Role
                  </button>
                </div>
              </div>

              {roleRows.length === 0 ? (
                <div style={{ color: "var(--ink-muted)", fontSize: "0.74rem" }}>
                  Click a preset above (e.g. <code>+ researcher</code>, <code>+ coder</code>) to route roles to dedicated keys.
                </div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: "0.45rem" }}>
                  {roleRows.map((row, idx) => (
                    <div
                      key={idx}
                      style={{
                        display: "grid",
                        gridTemplateColumns: "minmax(110px, 1fr) minmax(140px, 1.3fr) minmax(140px, 1.3fr) auto",
                        gap: "0.4rem",
                        alignItems: "center",
                      }}
                    >
                      <input
                        type="text"
                        aria-label={`Role name ${idx + 1}`}
                        placeholder="role (e.g. researcher)"
                        value={row.role}
                        onChange={(e) => {
                          const next = [...roleRows];
                          next[idx] = { ...row, role: e.target.value };
                          onRoleRowsChange(next);
                        }}
                        className="input mono"
                        style={{ minHeight: 32, padding: "4px 8px", fontSize: 12 }}
                      />
                      <select
                        aria-label={`Provider key for role ${row.role || idx + 1}`}
                        value={row.provider_key_id}
                        onChange={(e) => {
                          const next = [...roleRows];
                          next[idx] = { ...row, provider_key_id: e.target.value };
                          onRoleRowsChange(next);
                        }}
                        className="input"
                        style={{ minHeight: 32, padding: "4px 8px", fontSize: 12 }}
                      >
                        <option value="">Select key…</option>
                        {providerKeys.map((pk) => {
                          const isPinned = keyScope !== "pin" || pinnedKeyIds.includes(pk.key_id);
                          return (
                            <option key={pk.key_id} value={pk.key_id}>
                              {pk.name} ({pk.provider}){!isPinned ? " [unpinned]" : ""}
                            </option>
                          );
                        })}
                      </select>
                      <input
                        type="text"
                        aria-label={`Default model for role ${row.role || idx + 1}`}
                        placeholder="model (e.g. gemini-4-neon)"
                        value={row.default_model}
                        onChange={(e) => {
                          const next = [...roleRows];
                          next[idx] = { ...row, default_model: e.target.value };
                          onRoleRowsChange(next);
                        }}
                        className="input mono"
                        style={{ minHeight: 32, padding: "4px 8px", fontSize: 12 }}
                      />
                      <button
                        type="button"
                        className="btn"
                        aria-label={`Remove role ${row.role || idx + 1}`}
                        style={{ minHeight: 32, padding: "0 0.45rem", color: "var(--status-danger)" }}
                        onClick={() => onRoleRowsChange(roleRows.filter((_, i) => i !== idx))}
                      >
                        <Trash2 size={13} />
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}

          {validationError ? (
            <div role="alert" style={{ color: "var(--status-danger)", fontSize: "0.75rem" }}>
              {validationError}
            </div>
          ) : null}
        </div>
      )}
    </div>
  );
};
