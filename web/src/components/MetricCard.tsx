import { m } from "motion/react";
import type { ReactNode } from "react";

interface MetricCardProps {
  label: string;
  value: string;
  sublabel?: string;
  delta?: string;
  deltaTone?: "emerald" | "blue" | "amber" | "rose" | "neutral";
  icon?: ReactNode;
}

const DELTA_TONES = {
  emerald: "text-emerald-400 bg-emerald-500/10 border-emerald-500/20",
  blue: "text-blue-400 bg-blue-500/10 border-blue-500/20",
  amber: "text-amber-400 bg-amber-500/10 border-amber-500/20",
  rose: "text-rose-400 bg-rose-500/10 border-rose-500/20",
  neutral: "text-[#94A3B8] bg-[#161B26] border-[#1F2633]",
};

export function MetricCard({
  label,
  value,
  sublabel,
  delta,
  deltaTone = "neutral",
  icon,
}: MetricCardProps) {
  return (
    <m.div
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.18, ease: "easeOut" }}
      className="rounded-xl border border-[#1F2633] bg-[#11151E] p-4 transition-colors hover:border-[#2B3548]"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11px] font-medium uppercase tracking-[0.06em] text-[#64748B]">
          {label}
        </span>
        {icon && <span className="text-[#64748B]">{icon}</span>}
      </div>

      <div className="mt-2 flex items-baseline justify-between gap-2">
        <span className="font-mono text-2xl font-semibold tracking-tight text-[#F1F5F9] tabular-nums">
          {value}
        </span>
        {delta && (
          <span
            className={`rounded-md border px-1.5 py-0.5 font-mono text-[11px] font-medium tabular-nums ${DELTA_TONES[deltaTone]}`}
          >
            {delta}
          </span>
        )}
      </div>

      {sublabel && (
        <p className="mt-1.5 text-xs text-[#94A3B8] tabular-nums">{sublabel}</p>
      )}
    </m.div>
  );
}
