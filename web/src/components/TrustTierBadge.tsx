interface TrustTierBadgeProps {
  tier: string;
  riskClass?: string;
}

export function TrustTierBadge({ tier, riskClass }: TrustTierBadgeProps) {
  const norm = tier.toLowerCase();
  const cls =
    norm === "scheduled"
      ? "border-[#10B981]/40 bg-[#10B981]/15 text-[#34D399]"
      : norm === "assisted"
        ? "border-[#3B82F6]/40 bg-[#3B82F6]/15 text-[#60A5FA]"
        : norm === "quarantined"
          ? "border-[#EF4444]/50 bg-[#EF4444]/15 text-[#FCA5A5]"
          : "border-[#334155] bg-[#161B26] text-[#CBD5E1]";

  const isHardCapped = riskClass === "irreversible_wide";

  return (
    <span className="inline-flex flex-wrap items-center gap-1.5">
      <span
        className={`inline-flex items-center rounded border px-2 py-0.5 font-mono text-[10px] font-semibold uppercase ${cls}`}
      >
        {norm}
      </span>
      {isHardCapped && (
        <span className="inline-flex items-center rounded border border-[#F59E0B]/40 bg-[#F59E0B]/10 px-1.5 py-0.5 font-mono text-[10px] font-medium text-[#FBBF24]">
          HARD-CAPPED (&lt; SCHEDULED)
        </span>
      )}
    </span>
  );
}
