import { useState } from "react";
import type { AnalyticsBucketDto, ProviderUsageDto } from "../api/types";
import { formatCompactNumber, formatTimestamp, formatUsdFromNano } from "../lib/format";

interface SpendVsSavedChartProps {
  buckets: AnalyticsBucketDto[];
}

export function SpendVsSavedChart({ buckets }: SpendVsSavedChartProps) {
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);

  if (buckets.length === 0) {
    return (
      <div className="flex h-48 items-center justify-center text-xs text-[#64748B]">
        No timeseries buckets recorded in this window.
      </div>
    );
  }

  const width = 640;
  const height = 180;
  const padX = 14;
  const padTop = 14;
  const padBottom = 22;
  const plotW = width - padX * 2;
  const plotH = height - padTop - padBottom;

  const maxVal = Math.max(
    1,
    ...buckets.map((b) => Math.max(b.spent_nano_usd, b.saved_nano_usd))
  );

  const stepX = buckets.length > 1 ? plotW / (buckets.length - 1) : plotW;
  const toPoint = (idx: number, val: number) => {
    const x = padX + idx * stepX;
    const y = padTop + plotH - (val / maxVal) * plotH;
    return { x, y };
  };

  const spentPoints = buckets.map((b, i) => toPoint(i, b.spent_nano_usd));
  const savedPoints = buckets.map((b, i) => toPoint(i, b.saved_nano_usd));

  const toPath = (pts: { x: number; y: number }[]) =>
    pts.map((p, i) => `${i === 0 ? "M" : "L"} ${p.x.toFixed(1)} ${p.y.toFixed(1)}`).join(" ");

  const activeBucket = hoverIdx !== null ? buckets[hoverIdx] : null;

  return (
    <div className="relative">
      <div className="mb-2 flex items-center justify-between text-xs">
        <div className="flex items-center gap-4">
          <span className="inline-flex items-center gap-1.5 text-[#94A3B8]">
            <span className="h-2 w-2 rounded-full bg-[#3B82F6]" />
            Spent
          </span>
          <span className="inline-flex items-center gap-1.5 text-[#94A3B8]">
            <span className="h-2 w-2 rounded-full bg-[#10B981]" />
            Saved (Replay + Cache)
          </span>
        </div>
        {activeBucket && (
          <span className="font-mono text-[11px] text-[#F1F5F9] tabular-nums">
            {formatTimestamp(activeBucket.bucket_start)} · Spent{" "}
            {formatUsdFromNano(activeBucket.spent_nano_usd)} · Saved{" "}
            {formatUsdFromNano(activeBucket.saved_nano_usd)}
          </span>
        )}
      </div>

      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="h-48 w-full overflow-visible"
        role="img"
        aria-label="Spend vs Saved timeseries chart"
      >
        {/* Horizontal grid lines */}
        {[0.25, 0.5, 0.75, 1].map((ratio) => {
          const y = padTop + plotH * (1 - ratio);
          return (
            <line
              key={ratio}
              x1={padX}
              x2={width - padX}
              y1={y}
              y2={y}
              stroke="#1F2633"
              strokeDasharray="3 3"
              strokeWidth="1"
            />
          );
        })}

        {/* Saved line */}
        <path
          d={toPath(savedPoints)}
          fill="none"
          stroke="#10B981"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
        />

        {/* Spent line */}
        <path
          d={toPath(spentPoints)}
          fill="none"
          stroke="#3B82F6"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
        />

        {/* Hover targets */}
        {buckets.map((b, i) => {
          const x = padX + i * stepX;
          return (
            <g key={b.bucket_start}>
              {hoverIdx === i && (
                <>
                  <line
                    x1={x}
                    x2={x}
                    y1={padTop}
                    y2={padTop + plotH}
                    stroke="#334155"
                    strokeWidth="1"
                  />
                  <circle cx={spentPoints[i].x} cy={spentPoints[i].y} r="3.5" fill="#3B82F6" />
                  <circle cx={savedPoints[i].x} cy={savedPoints[i].y} r="3.5" fill="#10B981" />
                </>
              )}
              <rect
                x={Math.max(0, x - stepX / 2)}
                y={0}
                width={Math.max(8, stepX)}
                height={height}
                fill="transparent"
                onMouseEnter={() => setHoverIdx(i)}
                onMouseLeave={() => setHoverIdx(null)}
              />
            </g>
          );
        })}
      </svg>
    </div>
  );
}

interface TokenMixBarProps {
  inputTokens: number;
  outputTokens: number;
  cachedTokens: number;
}

export function TokenMixBar({
  inputTokens,
  outputTokens,
  cachedTokens,
}: TokenMixBarProps) {
  const total = Math.max(1, inputTokens + outputTokens + cachedTokens);
  const inPct = (inputTokens / total) * 100;
  const outPct = (outputTokens / total) * 100;
  const cachePct = (cachedTokens / total) * 100;

  return (
    <div className="space-y-3">
      <div className="flex h-3 w-full overflow-hidden rounded-full bg-[#161B26]">
        <div
          style={{ width: `${inPct}%` }}
          className="bg-[#3B82F6] transition-all duration-300"
          title={`Input: ${formatCompactNumber(inputTokens)}`}
        />
        <div
          style={{ width: `${outPct}%` }}
          className="bg-[#60A5FA] transition-all duration-300"
          title={`Output: ${formatCompactNumber(outputTokens)}`}
        />
        <div
          style={{ width: `${cachePct}%` }}
          className="bg-[#10B981] transition-all duration-300"
          title={`Cached/Replayed: ${formatCompactNumber(cachedTokens)}`}
        />
      </div>
      <div className="grid grid-cols-3 gap-2 text-xs">
        <div>
          <span className="inline-flex items-center gap-1.5 text-[#94A3B8]">
            <span className="h-2 w-2 rounded-full bg-[#3B82F6]" />
            Input
          </span>
          <p className="mt-0.5 font-mono text-sm font-semibold text-[#F1F5F9] tabular-nums">
            {formatCompactNumber(inputTokens)}
          </p>
        </div>
        <div>
          <span className="inline-flex items-center gap-1.5 text-[#94A3B8]">
            <span className="h-2 w-2 rounded-full bg-[#60A5FA]" />
            Output
          </span>
          <p className="mt-0.5 font-mono text-sm font-semibold text-[#F1F5F9] tabular-nums">
            {formatCompactNumber(outputTokens)}
          </p>
        </div>
        <div>
          <span className="inline-flex items-center gap-1.5 text-[#94A3B8]">
            <span className="h-2 w-2 rounded-full bg-[#10B981]" />
            Saved / Cached
          </span>
          <p className="mt-0.5 font-mono text-sm font-semibold text-[#34D399] tabular-nums">
            {formatCompactNumber(cachedTokens)}
          </p>
        </div>
      </div>
    </div>
  );
}

interface LatencyWaterfallProps {
  providers: ProviderUsageDto[];
}

export function LatencyWaterfall({ providers }: LatencyWaterfallProps) {
  if (providers.length === 0) {
    return (
      <div className="py-6 text-center text-xs text-[#64748B]">
        No provider latency data yet.
      </div>
    );
  }

  const maxLatency = Math.max(1, ...providers.map((p) => p.avg_latency_ms));

  return (
    <div className="space-y-3">
      {providers.map((p) => {
        const pct = Math.max(4, (p.avg_latency_ms / maxLatency) * 100);
        return (
          <div key={p.provider} className="space-y-1">
            <div className="flex items-center justify-between text-xs">
              <span className="font-mono font-medium text-[#F1F5F9]">
                {p.provider}
                <span className="ml-2 text-[#64748B]">
                  {p.calls} calls{p.fallbacks > 0 ? ` · ${p.fallbacks} fallback` : ""}
                </span>
              </span>
              <span className="font-mono text-[#94A3B8] tabular-nums">
                {p.avg_latency_ms}ms · {formatUsdFromNano(p.spent_nano_usd)}
              </span>
            </div>
            <div className="h-2 w-full overflow-hidden rounded-full bg-[#161B26]">
              <div
                style={{ width: `${pct}%` }}
                className="h-full rounded-full bg-[#3B82F6]"
              />
            </div>
          </div>
        );
      })}
    </div>
  );
}
