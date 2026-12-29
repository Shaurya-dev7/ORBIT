import React, { useEffect, useState } from "react";
import {
  AlertCircle,
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  FolderPlus,
  KeyRound,
  Plus,
  RefreshCw,
  Terminal,
  Trash2,
} from "lucide-react";
import type { ConsoleProject, NamedOrbitApiKey } from "../lib/consoleApi";

export interface ApiKeysViewProps {
  projects: ConsoleProject[];
  apiKeys: NamedOrbitApiKey[];
  busy?: boolean;
  onCreateProjectKey: (input: { name: string; project_id: string }) => Promise<void>;
  onRevealKey: (keyId: string) => Promise<string>;
  onRotateKey: (keyId: string) => Promise<void>;
  onRevokeKey: (keyId: string) => Promise<void>;
  onOpenConnectStudio?: () => void;
  onGoToProjects: () => void;
  onNotify?: (title: string, variant?: "success" | "error") => void;
}

function maskKey(k: NamedOrbitApiKey): string {
  return k.masked_key || `${k.key_prefix}••••••••`;
}

export const ApiKeysView: React.FC<ApiKeysViewProps> = ({
  projects,
  apiKeys,
  busy = false,
  onCreateProjectKey,
  onRevealKey,
  onRotateKey,
  onRevokeKey,
  onOpenConnectStudio,
  onGoToProjects,
  onNotify,
}) => {
  const [selectedProjId, setSelectedProjId] = useState<string>(projects[0]?.project_id ?? "");
  const [newKeyName, setNewKeyName] = useState("");
  const [showGlobal, setShowGlobal] = useState(false);
  const [showRevoked, setShowRevoked] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  useEffect(() => {
    if (projects.length > 0 && !projects.some((p) => p.project_id === selectedProjId)) {
      setSelectedProjId(projects[0].project_id);
    }
  }, [projects, selectedProjId]);

  const activeKeys = apiKeys.filter((k) => !k.revoked_at);
  const revokedKeys = apiKeys.filter((k) => Boolean(k.revoked_at));
  const projectKeys = activeKeys.filter((k) => Boolean(k.project_id));
  const globalKeys = activeKeys.filter((k) => !k.project_id);

  // Group active project-scoped keys by project_id (preserving projects order).
  const projectMap = new Map(projects.map((p) => [p.project_id, p]));
  const groupedProjectIds: string[] = [];
  for (const p of projects) {
    if (projectKeys.some((k) => k.project_id === p.project_id)) {
      groupedProjectIds.push(p.project_id);
    }
  }
  for (const k of projectKeys) {
    if (k.project_id && !groupedProjectIds.includes(k.project_id)) {
      groupedProjectIds.push(k.project_id);
    }
  }

  const handleCopy = async (k: NamedOrbitApiKey) => {
    if (!k.retrievable) return;
    setActionError(null);
    try {
      const secret = await onRevealKey(k.key_id);
      await navigator.clipboard.writeText(secret);
      setCopiedId(k.key_id);
      onNotify?.("Full key copied to clipboard", "success");
      window.setTimeout(() => setCopiedId(null), 1600);
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Failed to copy key";
      setActionError(msg);
      onNotify?.(msg, "error");
    }
  };

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedProjId) {
      setActionError("Create or select a project before generating a project API key.");
      return;
    }
    const targetProj = projectMap.get(selectedProjId);
    const existingForProj = projectKeys.filter((k) => k.project_id === selectedProjId).length;
    const label = newKeyName.trim() || `${targetProj?.slug ?? "project"}-key-${existingForProj + 1}`;
    setActionError(null);
    setSubmitting(true);
    try {
      await onCreateProjectKey({ name: label, project_id: selectedProjId });
      setNewKeyName("");
      onNotify?.("Key created — click Copy Key anytime to copy the full secret", "success");
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Failed to generate project API key";
      setActionError(msg);
      onNotify?.(msg, "error");
    } finally {
      setSubmitting(false);
    }
  };

  const renderRow = (k: NamedOrbitApiKey, showRotate: boolean) => {
    const retrievable = Boolean(k.retrievable);
    return (
      <div
        key={k.key_id}
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: "0.5rem",
          padding: "0.6rem 0.75rem",
          borderRadius: "6px",
          background: "var(--bg-inset)",
          border: "1px solid rgba(244, 234, 213, 0.1)",
        }}
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
          <div style={{ display: "flex", alignItems: "center", gap: "0.5rem", flexWrap: "wrap" }}>
            <strong style={{ fontSize: "0.82rem", color: "var(--ink-primary)" }}>{k.name}</strong>
            <code className="mono" style={{ fontSize: "0.75rem", color: "var(--accent-brand)" }}>
              {maskKey(k)}
            </code>
          </div>
          <div className="mono" style={{ fontSize: "0.68rem", color: "var(--ink-muted)" }}>
            created {k.created_at.slice(0, 10)}
            {k.last_used_at ? ` · last used ${k.last_used_at.slice(0, 10)}` : " · never used"}
          </div>
        </div>
        <div style={{ display: "flex", gap: "0.35rem", flexWrap: "wrap" }}>
          <button
            type="button"
            className="btn btn-sm"
            disabled={busy || submitting || !retrievable}
            title={retrievable ? "Copy full decrypted key to clipboard" : "Legacy key — rotate to enable copy"}
            onClick={() => void handleCopy(k)}
          >
            {copiedId === k.key_id ? <Check size={12} /> : <Copy size={12} />}
            {copiedId === k.key_id ? "Copied" : "Copy Key"}
          </button>
          {showRotate && (
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy || submitting}
              onClick={async () => {
                setActionError(null);
                setSubmitting(true);
                try {
                  await onRotateKey(k.key_id);
                  onNotify?.("Key rotated — click Copy Key to copy the new secret", "success");
                } catch (err) {
                  setActionError(err instanceof Error ? err.message : "Failed to rotate key");
                } finally {
                  setSubmitting(false);
                }
              }}
            >
              <RefreshCw size={11} /> Revoke &amp; Generate New
            </button>
          )}
          <button
            type="button"
            className="btn btn-sm"
            style={{ color: "var(--status-danger)" }}
            disabled={busy || submitting}
            onClick={async () => {
              setActionError(null);
              setSubmitting(true);
              try {
                await onRevokeKey(k.key_id);
                onNotify?.(`Revoked '${k.name}'`, "success");
              } catch (err) {
                setActionError(err instanceof Error ? err.message : "Failed to revoke key");
              } finally {
                setSubmitting(false);
              }
            }}
          >
            <Trash2 size={11} /> Revoke
          </button>
        </div>
      </div>
    );
  };

  return (
    <section
      data-testid="api-keys-view"
      className="console-surface"
      style={{ display: "grid", gap: 16 }}
    >
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", flexWrap: "wrap", gap: 10 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 16, fontWeight: 600, display: "flex", alignItems: "center", gap: 8 }}>
            <KeyRound size={16} color="var(--accent-brand)" />
            Project API Keys (<code>orb_proj_...</code>)
          </h2>
          <p style={{ margin: "4px 0 0", fontSize: 13, color: "var(--ink-secondary)" }}>
            Keys are locked to a single project and kept half-hidden on screen. Click <strong>Copy Key</strong> anytime to copy the full decrypted secret to your clipboard.
          </p>
        </div>
        {onOpenConnectStudio && (
          <button type="button" className="btn btn-sm" onClick={onOpenConnectStudio}>
            <Terminal size={13} /> AI / MCP Setup Studio
          </button>
        )}
      </div>

      {actionError && (
        <div
          role="alert"
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            padding: "0.6rem 0.85rem",
            borderRadius: "6px",
            background: "rgba(248, 113, 113, 0.12)",
            border: "1px solid rgba(248, 113, 113, 0.4)",
            color: "var(--status-danger)",
            fontSize: 13,
          }}
        >
          <AlertCircle size={15} />
          <span>{actionError}</span>
        </div>
      )}

      {projects.length === 0 ? (
        <div
          style={{
            padding: "1rem",
            background: "var(--bg-inset)",
            borderRadius: "8px",
            border: "1px dashed var(--border-hairline)",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 10,
            fontSize: 13,
            color: "var(--ink-secondary)",
          }}
        >
          <span>Create a project first so your API key is isolated and locked to it.</span>
          <button type="button" className="btn btn-primary btn-sm" onClick={onGoToProjects}>
            <FolderPlus size={14} /> Create a Project
          </button>
        </div>
      ) : (
        <form
          onSubmit={handleCreate}
          style={{
            display: "flex",
            gap: 8,
            flexWrap: "wrap",
            alignItems: "center",
            padding: "0.85rem",
            background: "var(--bg-inset)",
            borderRadius: "8px",
            border: "1px solid var(--border-hairline)",
          }}
        >
          <select
            aria-label="Select project for new API key"
            className="input"
            value={selectedProjId}
            onChange={(e) => setSelectedProjId(e.target.value)}
            style={{ minWidth: 180, flex: "0 1 220px" }}
          >
            {projects.map((p) => (
              <option key={p.project_id} value={p.project_id}>
                {p.name} ({p.slug})
              </option>
            ))}
          </select>
          <input
            type="text"
            className="input"
            placeholder="Key label (e.g. Cursor Laptop, Prod API)"
            value={newKeyName}
            onChange={(e) => setNewKeyName(e.target.value)}
            style={{ flex: 1, minWidth: 180 }}
          />
          <button
            type="submit"
            className="btn btn-primary btn-sm"
            disabled={busy || submitting || !selectedProjId}
          >
            <Plus size={13} /> {submitting ? "Generating..." : "Generate Project API Key"}
          </button>
        </form>
      )}

      {groupedProjectIds.length === 0 ? (
        <div style={{ fontSize: 13, color: "var(--ink-secondary)", padding: "4px 0" }}>
          No project-specific keys minted yet. Select a project above and click{" "}
          <strong>+ Generate Project API Key</strong>.
        </div>
      ) : (
        <div style={{ display: "grid", gap: 14 }}>
          {groupedProjectIds.map((pid) => {
            const proj = projectMap.get(pid);
            const keysForProj = projectKeys.filter((k) => k.project_id === pid);
            return (
              <div
                key={pid}
                style={{
                  display: "grid",
                  gap: 8,
                  padding: "0.85rem",
                  borderRadius: "8px",
                  border: "1px solid rgba(244, 234, 213, 0.1)",
                  background: "rgba(244, 234, 213, 0.02)",
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <strong style={{ fontSize: 13, color: "var(--ink-primary)" }}>
                      {proj ? proj.name : pid}
                    </strong>
                    {proj && (
                      <code className="mono" style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                        {proj.slug}
                      </code>
                    )}
                  </div>
                  <span className="mono" style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                    {keysForProj.length} {keysForProj.length === 1 ? "key" : "keys"}
                  </span>
                </div>
                {keysForProj.map((k) => renderRow(k, true))}
              </div>
            );
          })}
        </div>
      )}

      {/* Closed-by-default Advanced Global Workspace Keys accordion */}
      {globalKeys.length > 0 && (
        <div
          data-testid="global-keys-accordion"
          style={{
            border: "1px solid rgba(229, 169, 92, 0.28)",
            borderRadius: "8px",
            background: "var(--bg-inset)",
            overflow: "hidden",
          }}
        >
          <button
            type="button"
            aria-expanded={showGlobal}
            onClick={() => setShowGlobal((v) => !v)}
            style={{
              width: "100%",
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              padding: "0.7rem 0.9rem",
              background: "transparent",
              border: 0,
              color: "var(--accent-brand)",
              fontSize: 13,
              fontWeight: 600,
              cursor: "pointer",
            }}
          >
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              {showGlobal ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
              Advanced: Global Workspace Keys (Multi-Project)
            </span>
            <span className="mono" style={{ fontSize: 11, color: "var(--ink-muted)" }}>
              {globalKeys.length} {globalKeys.length === 1 ? "key" : "keys"}
            </span>
          </button>
          {showGlobal && (
            <div style={{ padding: "0 0.9rem 0.9rem", display: "grid", gap: 8 }}>
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 8,
                  padding: "0.5rem 0.7rem",
                  borderRadius: "6px",
                  background: "rgba(229, 169, 92, 0.1)",
                  border: "1px solid rgba(229, 169, 92, 0.3)",
                  color: "var(--ink-primary)",
                  fontSize: 12,
                }}
              >
                <AlertTriangle size={14} color="var(--accent-brand)" style={{ flexShrink: 0 }} />
                <span>
                  Global keys (<code>orb_ws_...</code>) require <code>X-Orbit-Project</code> and can access every project in this workspace.
                </span>
              </div>
              {globalKeys.map((k) => renderRow(k, false))}
            </div>
          )}
        </div>
      )}

      {revokedKeys.length > 0 && (
        <div>
          <button
            type="button"
            className="mono"
            onClick={() => setShowRevoked((v) => !v)}
            style={{
              background: "transparent",
              border: 0,
              padding: 0,
              color: "var(--ink-muted)",
              fontSize: 12,
              cursor: "pointer",
              textDecoration: "underline",
            }}
          >
            {showRevoked
              ? `Hide revoked keys (${revokedKeys.length})`
              : `Show revoked keys (${revokedKeys.length})`}
          </button>
          {showRevoked && (
            <div className="table-wrap" style={{ marginTop: 8, opacity: 0.7 }}>
              <table>
                <tbody className="mono">
                  {revokedKeys.map((k) => (
                    <tr key={k.key_id}>
                      <td>{k.name}</td>
                      <td>{maskKey(k)}</td>
                      <td>revoked</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}
    </section>
  );
};
