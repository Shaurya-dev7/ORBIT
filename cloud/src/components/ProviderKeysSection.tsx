import React, { useState } from "react";
import { ArrowDown, ArrowUp, KeyRound, Pencil, Plus, Power, RefreshCw, Trash2 } from "lucide-react";
import type { NamedProviderKey } from "../lib/consoleApi";
import { getProviderHealthMeta } from "../lib/providerHealth";
import { useUndoableAction } from "../lib/useUndoableAction";
import { ActionMenu, type ActionMenuItem } from "./ActionMenu";
import { ConfirmActionModal } from "./ConfirmActionModal";
import { ProviderSelect, type ProviderOption } from "./ProviderSelect";

export interface ProviderKeysSectionProps {
  providers: ProviderOption[];
  providerKeys: NamedProviderKey[];
  advancedMode: boolean;
  busy: boolean;
  runAction: (fn: () => Promise<void>) => Promise<void>;
  onAddProviderKey: (input: {
    name: string;
    provider: string;
    api_key: string;
    starting_balance_usd?: number | null;
    role_tags?: string[];
  }) => Promise<NamedProviderKey | void>;
  onRenameProviderKey: (keyId: string, name: string) => Promise<void>;
  onToggleProviderKey: (keyId: string, enabled: boolean) => Promise<void>;
  onDeleteProviderKey: (keyId: string) => Promise<void>;
  onVerifyProviderKey: (keyId: string) => Promise<{
    ok: boolean;
    status: string;
    http_status?: number | null;
    latency_ms: number;
    message: string;
  } | void>;
  onReorderProviderKeys: (keyIds: string[]) => Promise<void>;
  title?: string;
}

export const ProviderKeysSection: React.FC<ProviderKeysSectionProps> = ({
  providers,
  providerKeys,
  advancedMode,
  busy,
  runAction,
  onAddProviderKey,
  onRenameProviderKey,
  onToggleProviderKey,
  onDeleteProviderKey,
  onVerifyProviderKey,
  onReorderProviderKeys,
  title = "1. Your AI Keys (BYOK Vault)",
}) => {
  const [showAddKey, setShowAddKey] = useState(false);
  const [keyName, setKeyName] = useState("");
  const [keyProvider, setKeyProvider] = useState(providers[0]?.id ?? "openai");
  const [keySecret, setKeySecret] = useState("");
  const [keyStartingUsd, setKeyStartingUsd] = useState("");
  // Role tags are now managed on agents, not on provider keys/models.
  const [editingKeyId, setEditingKeyId] = useState<string | null>(null);
  const [editingKeyName, setEditingKeyName] = useState("");
  const [deletingKey, setDeletingKey] = useState<NamedProviderKey | null>(null);
  const [testingKeyId, setTestingKeyId] = useState<string | null>(null);
  const [verifyFeedbackById, setVerifyFeedbackById] = useState<
    Record<
      string,
      {
        ok: boolean;
        status: string;
        http_status?: number | null;
        latency_ms?: number;
        message: string;
      }
    >
  >({});

  const runUndoable = useUndoableAction();
  const enabledKeys = providerKeys.filter((k) => k.enabled);
  const autoFailoverActive = enabledKeys.length >= 2;

  async function verifyKeyWithFeedback(keyId: string, providerLabel?: string) {
    setTestingKeyId(keyId);
    setVerifyFeedbackById((prev) => ({
      ...prev,
      [keyId]: {
        ok: true,
        status: "testing",
        message: `Testing key against ${providerLabel ?? "provider"}...`,
      },
    }));
    try {
      const res = await onVerifyProviderKey(keyId);
      if (res) {
        setVerifyFeedbackById((prev) => ({
          ...prev,
          [keyId]: {
            ok: res.ok,
            status: res.status,
            http_status: res.http_status,
            latency_ms: res.latency_ms,
            message: res.message,
          },
        }));
      }
    } finally {
      setTestingKeyId((prev) => (prev === keyId ? null : prev));
    }
  }

  async function handleAddKey(e: React.FormEvent) {
    e.preventDefault();
    const parsedStart = keyStartingUsd.trim() ? Number(keyStartingUsd) : null;
    const selectedProviderLabel =
      providers.find((p) => p.id === keyProvider)?.label ?? keyProvider;
    await runAction(async () => {
      const created = await onAddProviderKey({
        name: keyName.trim() || `${keyProvider.toUpperCase()} Key`,
        provider: keyProvider,
        api_key: keySecret.trim(),
        starting_balance_usd: parsedStart !== null && Number.isFinite(parsedStart) ? parsedStart : null,
      });
      setKeyName("");
      setKeySecret("");
      setKeyStartingUsd("");
      setShowAddKey(false);
      if (created && created.key_id) {
        await verifyKeyWithFeedback(created.key_id, selectedProviderLabel);
      }
    });
  }

  async function handleMoveKey(idx: number, dir: -1 | 1) {
    const nextIdx = idx + dir;
    if (nextIdx < 0 || nextIdx >= providerKeys.length) return;
    const prevIds = providerKeys.map((k) => k.key_id);
    const ids = [...prevIds];
    const tmp = ids[idx];
    ids[idx] = ids[nextIdx];
    ids[nextIdx] = tmp;
    await runAction(() =>
      runUndoable({
        label: "Failover key order updated",
        execute: () => onReorderProviderKeys(ids),
        undo: () => onReorderProviderKeys(prevIds),
        undoSuccessLabel: "Key order restored.",
      }),
    );
  }

  return (
    <section className="card" style={{ display: "flex", flexDirection: "column", gap: "1rem" }}>
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: "0.75rem",
        }}
      >
        <div>
          <div style={{ display: "flex", alignItems: "center", gap: "0.6rem" }}>
            <KeyRound size={18} color="var(--accent-brand)" />
            <h2 style={{ margin: 0, fontSize: "1.08rem" }}>{title}</h2>
            {autoFailoverActive && (
              <span
                data-testid="auto-failover-badge"
                className="mono"
                style={{
                  fontSize: "0.72rem",
                  padding: "0.18rem 0.55rem",
                  borderRadius: "999px",
                  background: "rgba(16,185,129,0.14)",
                  border: "1px solid rgba(16,185,129,0.35)",
                  color: "var(--status-ok)",
                }}
              >
                Auto-Failover Active (#1 → #{enabledKeys.length})
              </span>
            )}
          </div>
          <p style={{ margin: "0.25rem 0 0", color: "var(--ink-secondary)", fontSize: "0.84rem" }}>
            Start with 1 AI key and go live immediately. Click <strong>+ Add Key</strong> to add backup keys (even for the same provider) for automatic failover.
          </p>
        </div>
        <button type="button" className="btn" onClick={() => setShowAddKey((v) => !v)}>
          <Plus size={15} /> Add Key
        </button>
      </div>

      {(showAddKey || providerKeys.length === 0) && (
        <form
          onSubmit={handleAddKey}
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(210px, 1fr))",
            gap: "0.9rem",
            padding: "1.15rem",
            background: "var(--bg-code)",
            borderRadius: "10px",
            border: "1px solid rgba(244, 234, 213, 0.1)",
            alignItems: "end",
          }}
        >
          <div style={{ display: "flex", flexDirection: "column", gap: "0.35rem", fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
            <span>Provider *</span>
            <ProviderSelect providers={providers} value={keyProvider} onChange={setKeyProvider} />
          </div>
          <label style={{ display: "flex", flexDirection: "column", gap: "0.35rem", fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
            <span>Key Name *</span>
            <input
              type="text"
              required
              placeholder="e.g. Main OpenAI"
              value={keyName}
              onChange={(e) => setKeyName(e.target.value)}
              className="input"
            />
          </label>
          <label style={{ display: "flex", flexDirection: "column", gap: "0.35rem", fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
            <span>API Key *</span>
            <input
              type="password"
              autoComplete="off"
              required
              placeholder={providers.find((p) => p.id === keyProvider)?.placeholder ?? "sk-..."}
              value={keySecret}
              onChange={(e) => setKeySecret(e.target.value)}
              className="input"
            />
          </label>
          <label style={{ display: "flex", flexDirection: "column", gap: "0.35rem", fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
            <span>Starting balance on this key ($)</span>
            <input
              type="number"
              step="0.01"
              min="0"
              placeholder="Optional (e.g. 25)"
              value={keyStartingUsd}
              onChange={(e) => setKeyStartingUsd(e.target.value)}
              className="input"
            />
          </label>
          <div style={{ display: "flex", alignItems: "flex-end", gap: "0.5rem" }}>
            <button type="submit" className="btn btn-primary" disabled={busy}>
              Save &amp; Test Key
            </button>
          </div>
        </form>
      )}

      {providerKeys.length > 0 && (
        <div style={{ display: "flex", flexDirection: "column", gap: "0.55rem" }}>
          {providerKeys.map((k, idx) => {
            const fb = verifyFeedbackById[k.key_id];
            const isTesting = testingKeyId === k.key_id;
            const effectiveStatus =
              fb && fb.status !== "testing" ? fb.status : k.last_health_status;
            const effectiveHttpStatus = fb?.http_status ?? k.last_health_http_status ?? null;
            const effectiveMsg = fb?.message ?? k.last_health_message ?? null;
            const health = getProviderHealthMeta(
              k.enabled,
              effectiveStatus,
              fb?.latency_ms ?? null,
              effectiveHttpStatus,
            );
            const providerLabel = providers.find((p) => p.id === k.provider)?.label ?? k.provider;
            const isFailing =
              !isTesting &&
              k.enabled &&
              (effectiveStatus === "invalid_key" ||
                effectiveStatus === "out_of_credits" ||
                effectiveStatus === "provider_error" ||
                effectiveStatus === "unreachable");
            return (
              <div
                key={k.key_id}
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  flexWrap: "wrap",
                  gap: "0.75rem",
                  padding: "0.75rem 0.9rem",
                  background: "var(--bg-inset)",
                  borderRadius: "8px",
                  border:
                    health.dotColor === "var(--status-danger)" && k.enabled
                      ? "1px solid rgba(239, 68, 68, 0.38)"
                      : "1px solid var(--border-hairline)",
                  opacity: k.enabled ? 1 : 0.65,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: "0.75rem", minWidth: 0 }}>
                  <span
                    aria-label={isTesting ? "Testing key" : health.label}
                    style={{
                      width: 9,
                      height: 9,
                      borderRadius: "50%",
                      background: isTesting ? "var(--accent-brand)" : health.dotColor,
                      flexShrink: 0,
                    }}
                  />
                  <div style={{ minWidth: 0 }}>
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        gap: "0.5rem",
                        flexWrap: "wrap",
                        fontWeight: 600,
                        fontSize: "0.9rem",
                      }}
                    >
                      <span>
                        #{idx + 1} {k.name}
                      </span>
                      <span className="mono" style={{ fontSize: "0.75rem", color: "#8F99AD" }}>
                        {k.provider} · {k.key_hint}
                      </span>
                      <span
                        className="mono"
                        data-testid={`provider-health-${k.key_id}`}
                        style={{
                          fontSize: "0.7rem",
                          padding: "0.12rem 0.48rem",
                          borderRadius: "999px",
                          background: isTesting ? "rgba(229, 152, 75, 0.14)" : health.pillBg,
                          border: `1px solid ${isTesting ? "rgba(229, 152, 75, 0.4)" : health.pillBorder}`,
                          color: isTesting ? "var(--accent-brand)" : health.pillColor,
                        }}
                      >
                        {isTesting ? `Testing against ${providerLabel}...` : health.label}
                      </span>
                    </div>
                    {isFailing && effectiveMsg && (
                      <div style={{ fontSize: "0.76rem", color: "var(--status-danger)", marginTop: "0.25rem" }}>
                        {effectiveStatus === "invalid_key"
                          ? `${providerLabel} rejected this key (${effectiveHttpStatus ?? 401}). Replace or delete it before routing traffic.`
                          : effectiveMsg}
                      </div>
                    )}
                    {false && k.role_tags.length > 0 && (
                      <div className="mono" style={{ fontSize: "0.72rem", color: "var(--accent-brand)" }}>
                        roles: {k.role_tags.join(", ")}
                      </div>
                    )}
                  </div>
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: "0.4rem", flexWrap: "wrap" }}>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.65rem", fontSize: "0.78rem" }}
                    onClick={() => void runAction(() => verifyKeyWithFeedback(k.key_id, providerLabel))}
                    disabled={busy || isTesting}
                  >
                    <RefreshCw size={13} /> {isTesting ? "Testing..." : "Test key"}
                  </button>
                  {editingKeyId === k.key_id ? (
                    <form
                      onSubmit={(e) => {
                        e.preventDefault();
                        const trimmed = editingKeyName.trim();
                        if (!trimmed) return;
                        void runAction(async () => {
                          await onRenameProviderKey(k.key_id, trimmed);
                          setEditingKeyId(null);
                        });
                      }}
                      style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
                    >
                      <input
                        type="text"
                        className="input"
                        value={editingKeyName}
                        onChange={(e) => setEditingKeyName(e.target.value)}
                        aria-label="New key name"
                        autoComplete="off"
                        style={{ minHeight: 32, width: 150, padding: "4px 8px", fontSize: 12.5 }}
                        autoFocus
                      />
                      <button
                        type="submit"
                        className="btn btn-primary"
                        style={{ minHeight: 32, padding: "0 0.65rem", fontSize: "0.78rem" }}
                        disabled={busy}
                      >
                        Save
                      </button>
                      <button
                        type="button"
                        className="btn"
                        style={{ minHeight: 32, padding: "0 0.55rem", fontSize: "0.78rem" }}
                        onClick={() => setEditingKeyId(null)}
                      >
                        Cancel
                      </button>
                    </form>
                  ) : (
                    <ActionMenu
                      ariaLabel={`Actions for ${k.name}`}
                      items={[
                        {
                          id: "rename",
                          label: "Rename",
                          icon: <Pencil size={13} />,
                          disabled: busy,
                          onSelect: () => {
                            setEditingKeyId(k.key_id);
                            setEditingKeyName(k.name);
                          },
                        },
                        {
                          id: "toggle",
                          label: k.enabled ? "Disable" : "Enable",
                          icon: <Power size={13} />,
                          disabled: busy,
                          onSelect: () =>
                            void runAction(() => {
                              const prevEnabled = k.enabled;
                              const nextEnabled = !prevEnabled;
                              return runUndoable({
                                label: `${k.name} ${nextEnabled ? "enabled" : "disabled"}`,
                                execute: () => onToggleProviderKey(k.key_id, nextEnabled),
                                undo: () => onToggleProviderKey(k.key_id, prevEnabled),
                                undoSuccessLabel: `${k.name} restored.`,
                              });
                            }),
                        },
                        ...(advancedMode
                          ? ([
                              {
                                id: "move-up",
                                label: "Move up",
                                icon: <ArrowUp size={13} />,
                                dividerBefore: true,
                                disabled: idx === 0 || busy,
                                onSelect: () => void handleMoveKey(idx, -1),
                              },
                              {
                                id: "move-down",
                                label: "Move down",
                                icon: <ArrowDown size={13} />,
                                disabled: idx === providerKeys.length - 1 || busy,
                                onSelect: () => void handleMoveKey(idx, 1),
                              },
                            ] satisfies ActionMenuItem[])
                          : []),
                        {
                          id: "delete",
                          label: "Delete key…",
                          icon: <Trash2 size={13} />,
                          danger: true,
                          dividerBefore: true,
                          disabled: busy,
                          onSelect: () => setDeletingKey(k),
                        },
                      ]}
                    />
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}

      <ConfirmActionModal
        open={Boolean(deletingKey)}
        title={deletingKey ? `Delete provider key "${deletingKey.name}"?` : "Delete provider key?"}
        impacts={[
          "Removes this encrypted provider key from your BYOK vault.",
          "Projects pinned exclusively to this key will stop routing until another key is added.",
        ]}
        safeNote="Your upstream provider account and billing are unaffected."
        confirmLabel="Delete key"
        busy={busy}
        onCancel={() => setDeletingKey(null)}
        onConfirm={async () => {
          if (!deletingKey) return;
          const targetId = deletingKey.key_id;
          await runAction(() => onDeleteProviderKey(targetId));
          setDeletingKey(null);
        }}
      />
    </section>
  );
};
