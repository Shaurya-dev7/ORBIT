import { Clock, Hand, Lock, ShieldAlert, UserCheck } from "lucide-react";

interface TrustTierBadgeProps {
  tier: string;
  riskClass?: string;
}

export function TrustTierBadge({ tier, riskClass }: TrustTierBadgeProps) {
  const norm = tier.toLowerCase();
  const cfg =
    norm === "scheduled"
      ? {
          cls: "border-[#10B981]/40 bg-[#10B981]/15 text-[#34D399]",
          icon: Clock,
        }
      : norm === "assisted"
        ? {
            cls: "border-[#3B82F6]/40 bg-[#3B82F6]/15 text-[#60A5FA]",
            icon: UserCheck,
          }
        : norm === "quarantined"
          ? {
              cls: "border-[#EF4444]/50 bg-[#EF4444]/15 text-[#FCA5A5]",
              icon: ShieldAlert,
            }
          : {
              cls: "border-[#475569] bg-[#161B26] text-[#CBD5E1]",
              icon: Hand,
            };

  const Icon = cfg.icon;
  const isHardCapped = riskClass === "irreversible_wide";

  return (
    <span className="inline-flex flex-wrap items-center gap-1.5">
      <span
        className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide ${cfg.cls}`}
      >
        <Icon className="h-3 w-3 shrink-0" strokeWidth={1.5} aria-hidden="true" />
        {norm}
      </span>
      {isHardCapped && (
        <span className="inline-flex items-center gap-1 rounded border border-[#F59E0B]/45 bg-[#F59E0B]/10 px-1.5 py-0.5 font-mono text-[10px] font-medium text-[#FCD34D]">
          <Lock className="h-2.5 w-2.5 shrink-0" strokeWidth={1.5} aria-hidden="true" />
          HARD-CAPPED (&lt; SCHEDULED)
        </span>
      )}
    </span>
  );
}
