import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  GitCompareArrows,
  ShieldAlert,
  XCircle,
} from "lucide-react";

interface StatusBadgeProps {
  status: string;
}

const STATUS_MAP: Record<string, string> = {
  completed: "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]",
  succeeded: "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]",
  healthy: "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]",
  active: "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]",
  running: "border-[#3B82F6]/35 bg-[#3B82F6]/10 text-[#60A5FA]",
  queued: "border-[#3B82F6]/30 bg-[#3B82F6]/10 text-[#93C5FD]",
  recovering: "border-[#F59E0B]/35 bg-[#F59E0B]/10 text-[#FCD34D]",
  paused: "border-[#F59E0B]/35 bg-[#F59E0B]/10 text-[#FCD34D]",
  outcome_unknown: "border-[#F59E0B]/35 bg-[#F59E0B]/10 text-[#FCD34D]",
  conflicted: "border-[#F59E0B]/45 bg-[#F59E0B]/15 text-[#FCD34D]",
  quarantined: "border-[#EF4444]/50 bg-[#EF4444]/15 text-[#FCA5A5]",
  draining: "border-[#F59E0B]/35 bg-[#F59E0B]/10 text-[#FCD34D]",
  failed: "border-[#F43F5E]/35 bg-[#F43F5E]/10 text-[#FDA4AF]",
  cancelled: "border-[#475569] bg-[#161B26] text-[#CBD5E1]",
  offline: "border-[#475569] bg-[#161B26] text-[#CBD5E1]",
};

function statusIcon(key: string) {
  if (key === "quarantined") return ShieldAlert;
  if (key === "conflicted") return GitCompareArrows;
  if (key === "completed" || key === "succeeded" || key === "healthy" || key === "active") {
    return CheckCircle2;
  }
  if (key === "failed") return XCircle;
  if (key === "paused" || key === "recovering" || key === "outcome_unknown" || key === "draining") {
    return AlertTriangle;
  }
  return Activity;
}

export function StatusBadge({ status }: StatusBadgeProps) {
  const key = status.toLowerCase();
  const cls =
    STATUS_MAP[key] ?? "border-[#334155] bg-[#161B26] text-[#CBD5E1]";
  const Icon = statusIcon(key);

  return (
    <span
      className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 font-mono text-[11px] font-medium uppercase tracking-wide ${cls}`}
    >
      <Icon className="h-3 w-3 shrink-0" strokeWidth={1.5} aria-hidden="true" />
      {status}
    </span>
  );
}
