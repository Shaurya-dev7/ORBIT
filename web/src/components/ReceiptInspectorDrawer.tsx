import { useEffect, useId, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Copy,
  Download,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  X,
} from "lucide-react";
import { orbitApi } from "../api/client";
import type {
  ActionOutcomeEvidenceDto,
  ReceiptRecordDto,
  ReceiptVerificationResultDto,
} from "../api/types";

interface ReceiptInspectorDrawerProps {
  open: boolean;
  onClose: () => void;
  receipt: ReceiptRecordDto | null;
  outcomes?: ActionOutcomeEvidenceDto[];
  initialVerification?: ReceiptVerificationResultDto | null;
}

function verificationBadgeStyle(
  rawStatus: string | { status: string; [key: string]: unknown },
): {
  label: string;
  cls: string;
  isOk: boolean;
} {
  const status =
    typeof rawStatus === "string"
      ? rawStatus
      : typeof rawStatus?.status === "string"
        ? rawStatus.status
        : "unverified";
  const norm = status.toLowerCase();
  if (norm === "verified") {
    return {
      label: "VERIFIED",
      cls: "border-[#10B981]/40 bg-[#10B981]/15 text-[#34D399]",
      isOk: true,
    };
  }
  if (norm === "verified_historical_key" || norm === "historical_key") {
    return {
      label: "VERIFIED_HISTORICAL_KEY",
      cls: "border-[#3B82F6]/40 bg-[#3B82F6]/15 text-[#60A5FA]",
      isOk: true,
    };
  }
  if (norm.includes("revoked")) {
    return {
      label: "KEY_REVOKED",
      cls: "border-[#F59E0B]/45 bg-[#F59E0B]/15 text-[#FCD34D]",
      isOk: false,
    };
  }
  if (norm.includes("tamper") || norm.includes("invalid")) {
    return {
      label: norm.includes("tamper") ? "TAMPERED" : "INVALID_SIGNATURE",
      cls: "border-[#EF4444]/50 bg-[#EF4444]/15 text-[#FCA5A5]",
      isOk: false,
    };
  }
  return {
    label: status.toUpperCase(),
    cls: "border-[#475569] bg-[#161B26] text-[#CBD5E1]",
    isOk: false,
  };
}

export function ReceiptInspectorDrawer({
  open,
  onClose,
  receipt,
  outcomes = [],
  initialVerification = null,
}: ReceiptInspectorDrawerProps) {
  const titleId = useId();
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);

  const [verifying, setVerifying] = useState(false);
  const [verification, setVerification] =
    useState<ReceiptVerificationResultDto | null>(initialVerification);
  const [verifyError, setVerifyError] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    setVerification(initialVerification);
    setVerifyError(null);
    setVerifying(false);
    setCopiedKey(null);
  }, [receipt?.receipt_id, initialVerification]);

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

  const receiptId = receipt?.receipt_id ?? "";
  const activeVerification =
    verification ?? receipt?.verification ?? initialVerification;

  // Auto-verify receipt signature on drawer open when no verification status is attached yet.
  useEffect(() => {
    if (!open || !receiptId || activeVerification) {
      return;
    }
    let cancelled = false;
    setVerifying(true);
    setVerifyError(null);
    void orbitApi
      .verifyReceipt(receiptId)
      .then((resp) => {
        if (!cancelled) setVerification(resp.result);
      })
      .catch((err) => {
        if (!cancelled) {
          setVerifyError(
            err instanceof Error ? err.message : "Failed to verify receipt signature",
          );
        }
      })
      .finally(() => {
        if (!cancelled) setVerifying(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, receiptId, activeVerification]);

  if (!open || !receipt) return null;

  const env = receipt.envelope;
  const payload = receipt.payload ?? env.payload ?? {};
  const workerObj =
    payload.worker && typeof payload.worker === "object"
      ? (payload.worker as Record<string, unknown>)
      : undefined;
  const signerKid = receipt.signer_kid ?? env.signer_kid ?? env.kid ?? "unknown";
  const signerSeq = receipt.signer_seq ?? env.signer_seq ?? 0;
  const badge = verificationBadgeStyle(
    activeVerification?.status ?? "unverified",
  );

  const signerTrustTier = String(
    payload.signer_trust_tier ??
      activeVerification?.signer_trust_tier ??
      "local_dev",
  );
  const sandboxTier = String(
    payload.sandbox_enforcement_tier ?? "unenforced_dev",
  );
  const workerId =
    typeof workerObj?.worker_id === "string"
      ? workerObj.worker_id
      : typeof payload.worker_id === "string"
        ? payload.worker_id
        : "—";
  const attemptEpoch =
    workerObj?.attempt_epoch !== undefined
      ? String(workerObj.attempt_epoch)
      : payload.attempt_epoch !== undefined
        ? String(payload.attempt_epoch)
        : "—";
  const baseTree =
    typeof payload.base_tree_sha === "string" ? payload.base_tree_sha : null;
  const postTree =
    typeof payload.post_tree_sha === "string" ? payload.post_tree_sha : null;
  const diffText =
    typeof payload.diff_text === "string" ? payload.diff_text : null;
  const toolCalls = Array.isArray(payload.tool_calls)
    ? (payload.tool_calls as Array<Record<string, unknown>>)
    : [];
  const verdicts = Array.isArray(payload.verifier_verdicts)
    ? (payload.verifier_verdicts as Array<Record<string, unknown>>)
    : [];
  const redacted = Boolean(payload.redacted);
  const preRedactionSha =
    typeof payload.pre_redaction_payload_sha256 === "string"
      ? payload.pre_redaction_payload_sha256
      : null;
  const merkleRoot =
    typeof payload.tool_calls_merkle_root === "string"
      ? payload.tool_calls_merkle_root
      : null;

  async function copyText(key: string, value: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedKey(key);
      setTimeout(() => {
        setCopiedKey((cur) => (cur === key ? null : cur));
      }, 1800);
    } catch {
      // Clipboard API unavailable in restricted contexts
    }
  }

  async function handleReverify() {
    if (!receiptId || verifying) return;
    setVerifying(true);
    setVerifyError(null);
    try {
      const resp = await orbitApi.verifyReceipt(receiptId);
      setVerification(resp.result);
    } catch (err) {
      setVerifyError(
        err instanceof Error ? err.message : "Failed to verify receipt signature",
      );
    } finally {
      setVerifying(false);
    }
  }

  function handleDownload() {
    const blob = new Blob([JSON.stringify(receipt, null, 2)], {
      type: "application/json",
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `orbit-receipt-${receiptId || signerKid}.json`;
    a.click();
    URL.revokeObjectURL(url);
  }

  const isSevereFailure =
    badge.label === "TAMPERED" ||
    badge.label === "KEY_REVOKED" ||
    badge.label === "INVALID_SIGNATURE";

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
        <div aria-live="polite" className="sr-only">
          {copiedKey ? "Hash copied to clipboard" : ""}
        </div>

        {/* Sticky Header */}
        <div className="sticky top-0 z-10 border-b border-[#1F2633] bg-[#0D1017] px-5 py-4">
          <div className="flex items-start justify-between gap-3">
            <div className="flex min-w-0 items-center gap-3">
              {badge.isOk ? (
                <ShieldCheck
                  className="h-5 w-5 shrink-0 text-[#34D399]"
                  strokeWidth={1.5}
                  aria-hidden="true"
                />
              ) : (
                <ShieldAlert
                  className="h-5 w-5 shrink-0 text-[#F87171]"
                  strokeWidth={1.5}
                  aria-hidden="true"
                />
              )}
              <div className="min-w-0">
                <h2 id={titleId} className="truncate text-sm font-semibold text-white">
                  Cryptographic run receipt proof
                </h2>
                <p className="truncate font-mono text-[11px] text-[#8A99B0] tabular-nums">
                  {receiptId || "unassigned"} · {env.schema_version ?? "orbit.receipt.v1"}
                </p>
              </div>
            </div>
            <button
              ref={closeBtnRef}
              type="button"
              onClick={onClose}
              aria-label="Close receipt inspector"
              className="flex min-h-9 min-w-9 items-center justify-center rounded-md text-[#94A3B8] hover:bg-[#161B26] hover:text-white"
            >
              <X className="h-4 w-4" strokeWidth={1.5} />
            </button>
          </div>

          <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
            <span
              className={`inline-flex items-center gap-1.5 rounded border px-2 py-0.5 font-mono text-[11px] font-semibold ${badge.cls}`}
            >
              {badge.isOk ? (
                <ShieldCheck className="h-3 w-3" strokeWidth={1.5} aria-hidden="true" />
              ) : (
                <AlertTriangle className="h-3 w-3" strokeWidth={1.5} aria-hidden="true" />
              )}
              {badge.label}
            </span>
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => void handleReverify()}
                disabled={verifying || !receiptId}
                className="inline-flex min-h-8 items-center gap-1.5 rounded-md border border-[#2C3547] bg-[#161B26] px-2.5 py-1 text-[11px] font-medium text-[#F1F5F9] hover:bg-[#1E2534] disabled:cursor-not-allowed disabled:opacity-50"
              >
                <RefreshCw
                  className={`h-3 w-3 ${verifying ? "animate-spin" : ""}`}
                  strokeWidth={1.5}
                  aria-hidden="true"
                />
                {verifying ? "Verifying..." : "Re-Verify Signature"}
              </button>
              <button
                type="button"
                onClick={handleDownload}
                className="inline-flex min-h-8 items-center gap-1.5 rounded-md border border-[#2C3547] bg-[#161B26] px-2.5 py-1 text-[11px] font-medium text-[#F1F5F9] hover:bg-[#1E2534]"
              >
                <Download className="h-3 w-3" strokeWidth={1.5} aria-hidden="true" />
                Download Receipt JSON
              </button>
            </div>
          </div>
        </div>

        {/* Scrollable Proof Chapters */}
        <div className="flex-1 divide-y divide-[#1F2633] overflow-y-auto px-5 text-xs">
          {/* Chapter 1: Cryptographic Verification & Trust Posture */}
          <section className="space-y-3 py-5">
            <h3 className="text-xs font-semibold text-white">
              Cryptographic verification &amp; trust posture
            </h3>
            <div className="flex flex-wrap gap-2 font-mono text-[11px]">
              <span
                className={`rounded border px-2 py-0.5 ${
                  signerTrustTier === "local_dev"
                    ? "border-[#F59E0B]/40 bg-[#F59E0B]/10 text-[#FCD34D]"
                    : "border-[#334155] bg-[#161B26] text-[#CBD5E1]"
                }`}
              >
                signer: {signerTrustTier}
              </span>
              <span
                className={`rounded border px-2 py-0.5 ${
                  sandboxTier === "unenforced_dev"
                    ? "border-[#F59E0B]/40 bg-[#F59E0B]/10 text-[#FCD34D]"
                    : "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]"
                }`}
              >
                sandbox: {sandboxTier}
              </span>
            </div>

            {verifyError && (
              <div
                role="alert"
                className="rounded-md border border-[#EF4444]/40 bg-[#EF4444]/10 p-3 text-[#FCA5A5]"
              >
                {verifyError}
              </div>
            )}

            {isSevereFailure && (
              <div
                role="alert"
                className="flex items-start gap-2 rounded-md border border-[#EF4444]/50 bg-[#EF4444]/10 p-3 text-[#FCA5A5]"
              >
                <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" strokeWidth={1.5} />
                <div>
                  <div className="font-semibold text-white">
                    Signature trust check failed ({badge.label})
                  </div>
                  <p className="mt-0.5">
                    Do not rely on this receipt as tamper-evident proof until the
                    signing key status and payload integrity are investigated.
                  </p>
                </div>
              </div>
            )}

            {(signerTrustTier === "local_dev" || sandboxTier === "unenforced_dev") && (
              <div className="flex items-start gap-2 rounded-md border border-[#F59E0B]/35 bg-[#F59E0B]/10 p-3 text-[#FCD34D]">
                <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" strokeWidth={1.5} />
                <div>
                  <strong>Dev Trust Warning:</strong>{" "}
                  {signerTrustTier === "local_dev" &&
                    "Signed with a local_dev key (not hardware-isolated). "}
                  {sandboxTier === "unenforced_dev" &&
                    "Executed in an unenforced_dev sandbox tier."}
                </div>
              </div>
            )}
          </section>

          {/* Chapter 2: Identity & Key Metadata */}
          <section className="space-y-3 py-5">
            <h3 className="text-xs font-semibold text-white">
              Identity &amp; key metadata
            </h3>
            <dl className="grid gap-3 font-mono text-[11px] sm:grid-cols-2">
              <div>
                <dt className="font-sans text-[#94A3B8]">Worker ID</dt>
                <dd className="mt-0.5 text-white">{workerId}</dd>
              </div>
              <div>
                <dt className="font-sans text-[#94A3B8]">Attempt epoch</dt>
                <dd className="mt-0.5 text-white tabular-nums">{attemptEpoch}</dd>
              </div>
              <div>
                <dt className="font-sans text-[#94A3B8]">Signer key ID</dt>
                <dd className="mt-0.5 truncate text-white" title={signerKid}>
                  {signerKid}
                </dd>
              </div>
              <div>
                <dt className="font-sans text-[#94A3B8]">Signer sequence</dt>
                <dd className="mt-0.5 text-white tabular-nums">{signerSeq}</dd>
              </div>
            </dl>
            {redacted && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-[#3B82F6]/35 bg-[#3B82F6]/10 p-3 font-mono text-[11px] text-[#93C5FD]">
                <span className="truncate">
                  PII Redacted · pre_redaction_payload_sha256:{" "}
                  {preRedactionSha ?? "unavailable"}
                </span>
                {preRedactionSha && (
                  <button
                    type="button"
                    onClick={() => void copyText("pre", preRedactionSha)}
                    className="inline-flex shrink-0 items-center gap-1 rounded border border-[#3B82F6]/40 px-2 py-0.5 text-[10px] hover:bg-[#3B82F6]/20"
                  >
                    {copiedKey === "pre" ? (
                      <>
                        <Check className="h-3 w-3" /> Copied
                      </>
                    ) : (
                      <>
                        <Copy className="h-3 w-3" /> Copy
                      </>
                    )}
                  </button>
                )}
              </div>
            )}
          </section>

          {/* Chapter 3: Workspace Diff & Tree Hashes */}
          {(baseTree || postTree || diffText) && (
            <section className="space-y-3 py-5">
              <h3 className="text-xs font-semibold text-white">
                Workspace diff &amp; tree hashes
              </h3>
              <div className="space-y-1.5 rounded-md border border-[#1F2633] bg-[#0B0D12] p-3 font-mono text-[11px] text-[#CBD5E1]">
                {[
                  { label: "base_tree_sha", val: baseTree },
                  { label: "post_tree_sha", val: postTree },
                ].map((row) => (
                  <div key={row.label} className="flex items-center justify-between gap-2">
                    <span className="truncate tabular-nums">
                      <span className="text-[#94A3B8]">{row.label}: </span>
                      {row.val ?? "—"}
                    </span>
                    {row.val && (
                      <button
                        type="button"
                        aria-label={`Copy ${row.label}`}
                        onClick={() => void copyText(row.label, row.val!)}
                        className="shrink-0 rounded p-1 text-[#94A3B8] hover:bg-[#161B26] hover:text-white"
                      >
                        {copiedKey === row.label ? (
                          <Check className="h-3 w-3 text-[#34D399]" />
                        ) : (
                          <Copy className="h-3 w-3" />
                        )}
                      </button>
                    )}
                  </div>
                ))}
              </div>
              {diffText && (
                <pre className="max-h-60 overflow-auto rounded-md border border-[#1F2633] bg-[#0B0D12] p-3 font-mono text-[11px] leading-relaxed">
                  {diffText.split("\n").map((line, i) => {
                    const cls = line.startsWith("+")
                      ? "text-[#34D399]"
                      : line.startsWith("-")
                        ? "text-[#FDA4AF]"
                        : line.startsWith("@@")
                          ? "text-[#93C5FD]"
                          : "text-[#CBD5E1]";
                    return (
                      <div key={i} className={cls}>
                        {line || " "}
                      </div>
                    );
                  })}
                </pre>
              )}
            </section>
          )}

          {/* Chapter 4: Tool Calls & Merkle Root */}
          {(toolCalls.length > 0 || merkleRoot) && (
            <section className="space-y-3 py-5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h3 className="text-xs font-semibold text-white">
                  Tool &amp; shell calls ({toolCalls.length})
                </h3>
                {merkleRoot && (
                  <button
                    type="button"
                    onClick={() => void copyText("merkle", merkleRoot)}
                    className="inline-flex items-center gap-1 font-mono text-[10px] text-[#94A3B8] hover:text-white"
                    title={`Merkle root: ${merkleRoot}`}
                  >
                    root: {merkleRoot.slice(0, 12)}
                    {copiedKey === "merkle" ? (
                      <Check className="h-3 w-3 text-[#34D399]" />
                    ) : (
                      <Copy className="h-3 w-3" />
                    )}
                  </button>
                )}
              </div>
              {toolCalls.length > 0 && (
                <div className="table-wrap rounded-md border border-[#1F2633]">
                  <table className="w-full text-left font-mono text-[11px]">
                    <thead className="bg-[#11151E] text-[#94A3B8]">
                      <tr>
                        <th className="px-3 py-2 font-medium">#</th>
                        <th className="px-3 py-2 font-medium">Tool</th>
                        <th className="px-3 py-2 font-medium">Exit</th>
                        <th className="px-3 py-2 font-medium">Duration</th>
                        <th className="px-3 py-2 font-medium">Args digest</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[#1F2633]">
                      {toolCalls.map((tc, i) => {
                        const exitCode = tc.exit_code;
                        const exitOk = exitCode === 0 || exitCode === "0";
                        return (
                          <tr key={i}>
                            <td className="px-3 py-2 text-[#8A99B0] tabular-nums">
                              {i + 1}
                            </td>
                            <td className="px-3 py-2 text-white">
                              {String(tc.tool_name ?? tc.name ?? "—")}
                            </td>
                            <td className="px-3 py-2">
                              <span
                                className={`rounded border px-1.5 py-0.5 text-[10px] tabular-nums ${
                                  exitCode === undefined || exitCode === null
                                    ? "border-[#334155] text-[#94A3B8]"
                                    : exitOk
                                      ? "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]"
                                      : "border-[#EF4444]/40 bg-[#EF4444]/10 text-[#FCA5A5]"
                                }`}
                              >
                                {exitCode !== undefined && exitCode !== null
                                  ? String(exitCode)
                                  : "—"}
                              </span>
                            </td>
                            <td className="px-3 py-2 text-[#CBD5E1] tabular-nums">
                              {tc.duration_ms !== undefined ? `${tc.duration_ms}ms` : "—"}
                            </td>
                            <td className="px-3 py-2 text-[#94A3B8] tabular-nums">
                              {String(tc.args_sha256 ?? "—").slice(0, 12)}
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </section>
          )}

          {/* Verifier Verdicts */}
          {verdicts.length > 0 && (
            <section className="space-y-2 py-5">
              <h3 className="text-xs font-semibold text-white">
                Verifier verdicts ({verdicts.length})
              </h3>
              <pre className="overflow-auto rounded-md border border-[#1F2633] bg-[#0B0D12] p-3 font-mono text-[11px] text-[#CBD5E1]">
                {JSON.stringify(verdicts, null, 2)}
              </pre>
            </section>
          )}

          {/* Action Outcomes */}
          {outcomes.length > 0 && (
            <section className="space-y-2 py-5">
              <h3 className="text-xs font-semibold text-white">
                Action outcomes evidence ({outcomes.length})
              </h3>
              <div className="table-wrap rounded-md border border-[#1F2633]">
                <table className="w-full text-left font-mono text-[11px]">
                  <thead className="bg-[#11151E] text-[#94A3B8]">
                    <tr>
                      <th className="px-3 py-2 font-medium">Kind</th>
                      <th className="px-3 py-2 font-medium">Reversibility</th>
                      <th className="px-3 py-2 font-medium">Status</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-[#1F2633]">
                    {outcomes.map((o, i) => {
                      const raw = o as Record<string, unknown>;
                      const kind = String(
                        raw.action_class ?? raw.action_kind ?? "—",
                      );
                      const status = String(
                        raw.verification_status ??
                          raw.outcome_status ??
                          raw.status ??
                          "—",
                      );
                      return (
                        <tr key={o.outcome_id ?? i}>
                          <td className="px-3 py-2 text-white">{kind}</td>
                          <td className="px-3 py-2 text-[#CBD5E1]">
                            {o.reversibility_class ?? "—"}
                          </td>
                          <td className="px-3 py-2 text-[#CBD5E1]">{status}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </section>
          )}
        </div>
      </div>
    </div>
  );
}
