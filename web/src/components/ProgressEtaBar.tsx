import { m } from "motion/react";
import { formatDurationMs } from "../lib/format";

interface ProgressEtaBarProps {
  progressPct: number;
  elapsedMs: number;
  etaMs?: number | null;
  status: string;
  completedTasks: number;
  totalTasks: number;
}

export function ProgressEtaBar({
  progressPct,
  elapsedMs,
  etaMs,
  status,
  completedTasks,
  totalTasks,
}: ProgressEtaBarProps) {
  const clamped = Math.max(0, Math.min(100, progressPct));
  const isFailed = status === "failed";
  const isCompleted = status === "completed";
  const isPaused = status === "paused";

  const barColor = isFailed
    ? "bg-[#F43F5E]"
    : isCompleted
      ? "bg-[#10B981]"
      : isPaused
        ? "bg-[#F59E0B]"
        : "bg-[#3B82F6]";

  return (
    <div className="space-y-1.5">
      <div className="flex items-center justify-between text-xs">
        <span className="font-mono text-[#F1F5F9] tabular-nums">
          {completedTasks}/{totalTasks} tasks ({clamped.toFixed(0)}%)
        </span>
        <span className="font-mono text-[#94A3B8] tabular-nums">
          Elapsed {formatDurationMs(elapsedMs)} · ETA{" "}
          {isCompleted ? "Done" : formatDurationMs(etaMs)}
        </span>
      </div>
      <div className="h-2 w-full overflow-hidden rounded-full bg-[#161B26]">
        <m.div
          className={`h-full rounded-full ${barColor}`}
          initial={{ width: 0 }}
          animate={{ width: `${clamped}%` }}
          transition={{ duration: 0.35, ease: "easeOut" }}
        />
      </div>
    </div>
  );
}
