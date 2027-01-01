interface StatusBadgeProps {
  status: string;
}

const STATUS_MAP: Record<string, string> = {
  completed: "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]",
  succeeded: "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]",
  healthy: "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]",
  active: "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]",
  running: "border-[#3B82F6]/30 bg-[#3B82F6]/10 text-[#60A5FA]",
  queued: "border-[#3B82F6]/25 bg-[#3B82F6]/10 text-[#93C5FD]",
  recovering: "border-[#F59E0B]/30 bg-[#F59E0B]/10 text-[#FBBF24]",
  paused: "border-[#F59E0B]/30 bg-[#F59E0B]/10 text-[#FBBF24]",
  outcome_unknown: "border-[#F59E0B]/30 bg-[#F59E0B]/10 text-[#FBBF24]",
  conflicted: "border-[#F59E0B]/40 bg-[#F59E0B]/15 text-[#FCD34D]",
  quarantined: "border-[#EF4444]/50 bg-[#EF4444]/15 text-[#FCA5A5]",
  draining: "border-[#F59E0B]/30 bg-[#F59E0B]/10 text-[#FBBF24]",
  failed: "border-[#F43F5E]/30 bg-[#F43F5E]/10 text-[#FB7185]",
  cancelled: "border-[#64748B]/30 bg-[#64748B]/10 text-[#94A3B8]",
  offline: "border-[#64748B]/30 bg-[#64748B]/10 text-[#94A3B8]",
};

export function StatusBadge({ status }: StatusBadgeProps) {
  const key = status.toLowerCase();
  const cls =
    STATUS_MAP[key] ?? "border-[#1F2633] bg-[#161B26] text-[#94A3B8]";

  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded border px-2 py-0.5 font-mono text-[11px] font-medium uppercase tracking-wide ${cls}`}
    >
      <span className="h-1.5 w-1.5 rounded-full bg-current" />
      {status}
    </span>
  );
}
