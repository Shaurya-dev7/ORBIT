import { useEffect, useState } from "react";
import { Download, RefreshCw, ShieldAlert, ShieldCheck, X } from "lucide-react";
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
      cls: "border-[#F59E0B]/40 bg-[#F59E0B]/15 text-[#FBBF24]",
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
    cls: "border-[#334155] bg-[#161B26] text-[#94A3B8]",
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
  const [verifying, setVerifying] = useState(false);
  const [verification, setVerification] =
    useState<ReceiptVerificationResultDto | null>(initialVerification);
  const [verifyError, setVerifyError] = useState<string | null>(null);

  useEffect(() => {
    setVerification(initialVerification);
    setVerifyError(null);
    setVerifying(false);
  }, [receipt?.receipt_id, initialVerification]);

  if (!open || !receipt) return null;

  const env = receipt.envelope;
  const payload = receipt.payload ?? env.payload ?? {};
  const signerKid = receipt.signer_kid ?? env.signer_kid ?? env.kid ?? "unknown";
  const signerSeq = receipt.signer_seq ?? env.signer_seq ?? 0;
  const activeVerification =
    verification ?? receipt.verification ?? initialVerification;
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
  const baseTree = typeof payload.base_tree_sha === "string" ? payload.base_tree_sha : null;
  const postTree = typeof payload.post_tree_sha === "string" ? payload.post_tree_sha : null;
  const diffText = typeof payload.diff_text === "string" ? payload.diff_text : null;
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

  const receiptId =
    receipt.receipt_id ??
    (typeof payload.receipt_id === "string" ? payload.receipt_id : "");

  async function handleReverify() {
    if (!receiptId) return;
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

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-black/70"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-label="Receipt Inspector"
    >
      <div
        className="flex h-full w-full max-w-2xl flex-col border-l border-[#1F2633] bg-[#0D1017] text-[#F1F5F9] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[#1F2633] px-5 py-4">
          <div className="flex items-center gap-3">
            {badge.isOk ? (
              <ShieldCheck className="h-5 w-5 text-[#34D399]" />
            ) : (
              <ShieldAlert className="h-5 w-5 text-[#F87171]" />
            )}
            <div>
              <h2 className="text-sm font-semibold text-white">
                Cryptographic Run Receipt Proof
              </h2>
              <p className="font-mono text-[11px] text-[#64748B]">
                {env.schema_version ?? "orbit.receipt.v1"} · kid: {signerKid} · seq: {signerSeq}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close receipt inspector"
            className="rounded p-1.5 text-[#94A3B8] hover:bg-[#161B26] hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex-1 space-y-5 overflow-y-auto p-5 text-xs">
          {/* Status & Action Row */}
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[#1F2633] bg-[#11151E] p-3">
            <div className="flex flex-wrap items-center gap-2">
              <span
                className={`inline-flex items-center rounded border px-2 py-0.5 font-mono text-[11px] font-semibold ${badge.cls}`}
              >
                {badge.label}
              </span>
              <span
                className={`rounded border px-2 py-0.5 font-mono text-[10px] ${
                  signerTrustTier === "local_dev"
                    ? "border-[#F59E0B]/40 bg-[#F59E0B]/10 text-[#FBBF24]"
                    : "border-[#334155] bg-[#161B26] text-[#94A3B8]"
                }`}
              >
                signer: {signerTrustTier}
              </span>
              <span
                className={`rounded border px-2 py-0.5 font-mono text-[10px] ${
                  sandboxTier === "unenforced_dev"
                    ? "border-[#F59E0B]/40 bg-[#F59E0B]/10 text-[#FBBF24]"
                    : "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]"
                }`}
              >
                sandbox: {sandboxTier}
              </span>
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={handleReverify}
                disabled={verifying || !receiptId}
                className="inline-flex items-center gap-1.5 rounded border border-[#2C3547] bg-[#161B26] px-2.5 py-1 text-[11px] font-medium text-[#F1F5F9] hover:bg-[#1E2534] disabled:opacity-50"
              >
                <RefreshCw className={`h-3 w-3 ${verifying ? "animate-spin" : ""}`} />
                Re-Verify Signature
              </button>
              <button
                type="button"
                onClick={handleDownload}
                className="inline-flex items-center gap-1.5 rounded border border-[#2C3547] bg-[#161B26] px-2.5 py-1 text-[11px] font-medium text-[#F1F5F9] hover:bg-[#1E2534]"
              >
                <Download className="h-3 w-3" />
                Download Receipt JSON
              </button>
            </div>
          </div>

          {verifyError && (
            <div className="rounded border border-[#EF4444]/40 bg-[#EF4444]/10 p-2.5 text-[#FCA5A5]">
              {verifyError}
            </div>
          )}

          {(signerTrustTier === "local_dev" || sandboxTier === "unenforced_dev") && (
            <div className="rounded-lg border border-[#F59E0B]/30 bg-[#F59E0B]/10 p-3 text-[#FCD34D]">
              <strong>Dev Trust Warning:</strong>{" "}
              {signerTrustTier === "local_dev" &&
                "Signed with a local_dev key (not hardware-isolated). "}
              {sandboxTier === "unenforced_dev" &&
                "Executed in an unenforced_dev sandbox tier."}
            </div>
          )}

          {redacted && (
            <div className="rounded-lg border border-[#3B82F6]/30 bg-[#3B82F6]/10 p-3 font-mono text-[11px] text-[#93C5FD]">
              PII Redacted · pre_redaction_payload_sha256:{" "}
              {preRedactionSha ?? "unavailable"}
            </div>
          )}

          {/* Tree Hashes & Diff */}
          {(baseTree || postTree || diffText) && (
            <section className="space-y-2">
              <h3 className="font-semibold uppercase tracking-wider text-[#94A3B8]">
                Workspace Tree Proof
              </h3>
              <div className="rounded border border-[#1F2633] bg-[#0B0D12] p-3 font-mono text-[11px] text-[#CBD5E1]">
                <div>base_tree_sha: {baseTree ?? "—"}</div>
                <div>post_tree_sha: {postTree ?? "—"}</div>
              </div>
              {diffText && (
                <pre className="max-h-56 overflow-auto rounded border border-[#1F2633] bg-[#0B0D12] p-3 font-mono text-[11px] text-[#CBD5E1]">
                  {diffText}
                </pre>
              )}
            </section>
          )}

          {/* Tool / Shell Calls */}
          {toolCalls.length > 0 && (
            <section className="space-y-2">
              <h3 className="font-semibold uppercase tracking-wider text-[#94A3B8]">
                Tool &amp; Shell Calls ({toolCalls.length})
              </h3>
              <div className="overflow-x-auto rounded border border-[#1F2633]">
                <table className="w-full text-left font-mono text-[11px]">
                  <thead className="bg-[#11151E] text-[#64748B]">
                    <tr>
                      <th className="px-3 py-2">Tool</th>
                      <th className="px-3 py-2">Exit</th>
                      <th className="px-3 py-2">Duration</th>
                      <th className="px-3 py-2">Args Digest</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-[#1F2633]">
                    {toolCalls.map((tc, i) => (
                      <tr key={i}>
                        <td className="px-3 py-2 text-white">
                          {String(tc.tool_name ?? tc.name ?? "—")}
                        </td>
                        <td className="px-3 py-2 text-[#94A3B8]">
                          {String(tc.exit_code ?? "—")}
                        </td>
                        <td className="px-3 py-2 text-[#94A3B8]">
                          {String(tc.duration_ms ?? "—")}ms
                        </td>
                        <td className="px-3 py-2 text-[#64748B]">
                          {String(tc.args_sha256 ?? "—").slice(0, 12)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          )}

          {/* Structured Verifier Verdicts */}
          {verdicts.length > 0 && (
            <section className="space-y-2">
              <h3 className="font-semibold uppercase tracking-wider text-[#94A3B8]">
                Verifier Verdicts ({verdicts.length})
              </h3>
              <pre className="overflow-auto rounded border border-[#1F2633] bg-[#0B0D12] p-3 font-mono text-[11px] text-[#CBD5E1]">
                {JSON.stringify(verdicts, null, 2)}
              </pre>
            </section>
          )}

          {/* Action Outcomes */}
          {outcomes.length > 0 && (
            <section className="space-y-2">
              <h3 className="font-semibold uppercase tracking-wider text-[#94A3B8]">
                Action Outcomes Evidence ({outcomes.length})
              </h3>
              <div className="overflow-x-auto rounded border border-[#1F2633]">
                <table className="w-full text-left font-mono text-[11px]">
                  <thead className="bg-[#11151E] text-[#64748B]">
                    <tr>
                      <th className="px-3 py-2">Kind</th>
                      <th className="px-3 py-2">Reversibility</th>
                      <th className="px-3 py-2">Status</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-[#1F2633]">
                    {outcomes.map((o, i) => (
                      <tr key={o.outcome_id ?? i}>
                        <td className="px-3 py-2 text-white">
                          {o.action_kind ?? "—"}
                        </td>
                        <td className="px-3 py-2 text-[#94A3B8]">
                          {o.reversibility_class ?? "—"}
                        </td>
                        <td className="px-3 py-2 text-[#94A3B8]">
                          {o.status ?? "—"}
                        </td>
                      </tr>
                    ))}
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
