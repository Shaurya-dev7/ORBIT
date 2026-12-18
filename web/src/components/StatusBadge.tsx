interface StatusBadgeProps {
  status: string;
}

const STYLES: Record<string, string> = {
  completed: "bg-emerald-500/15 text-emerald-300 border-emerald-500/30",
  succeeded: "bg-emerald-500/15 text-emerald-300 border-emerald-500/30",
  active: "bg-emerald-500/15 text-emerald-300 border-emerald-500/30",
  online: "bg-emerald-500/15 text-emerald-300 border-emerald-500/30",
  running: "bg-sky-500/15 text-sky-300 border-sky-500/30",
  queued: "bg-slate-500/20 text-slate-300 border-slate-500/30",
  paused: "bg-amber-500/15 text-amber-300 border-amber-500/30",
  outcome_unknown: "bg-amber-500/15 text-amber-300 border-amber-500/30",
  draining: "bg-amber-500/15 text-amber-300 border-amber-500/30",
  failed: "bg-rose-500/15 text-rose-300 border-rose-500/30",
  suspended: "bg-rose-500/15 text-rose-300 border-rose-500/30",
  cancelled: "bg-slate-600/20 text-slate-400 border-slate-600/30",
};

export function StatusBadge({ status }: StatusBadgeProps) {
  const key = status.toLowerCase();
  const cls = STYLES[key] ?? "bg-violet-500/15 text-violet-300 border-violet-500/30";
  return (
    <span className={`inline-flex items-center rounded-full border px-2.5 py-0.5 text-xs font-medium ${cls}`}>
      {status}
    </span>
  );
}
