// Pure, zero-DOM pricing calculation engine matching crates/orbit-core/src/cloud.rs
// and crates/orbit-core/src/admin.rs (DEFAULT_INR_PER_USD_RATE_MILLIS = 92_830).

export const INR_PER_USD = 92.83;

export const RATES_USD = {
  gatewayPer1k: 0.5, // 500_000 NanoUsd / call
  stepPer1k: 1.5, // 1_500_000 NanoUsd / step
  securityPer1k: 2.5, // 2_500_000 NanoUsd / check
  sandboxBase: 0.001, // 1_000_000 NanoUsd / run
  sandboxPerVcpuSec: 0.00005, // 50_000 NanoUsd / vCPU-s
  defaultSandboxVcpuSecs: 5,
  storagePerGbMonth: 0.15, // 5_000_000 NanoUsd / GB-day * 30
} as const;

export interface PricingInputs {
  gatewayCalls: number;
  durableSteps: number;
  securityChecks: number;
  sandboxRuns: number;
  sandboxVcpuSecs?: number;
  storageGbMonths: number;
}

export interface PricingBreakdown {
  gatewayUsd: number;
  stepsUsd: number;
  securityUsd: number;
  sandboxUsd: number;
  storageUsd: number;
  totalUsd: number;
  totalInr: number;
  recommendedUsdPack: string;
  recommendedInrPack: string;
}

export function clampNonNegative(value: unknown): number {
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n) || n <= 0) return 0;
  return Math.min(n, 1_000_000_000);
}

export function selectUsdPack(totalUsd: number): string {
  if (totalUsd <= 0) return "$25 Starter Pack (Minimum Prepaid)";
  if (totalUsd <= 25) return "$25 Starter Pack";
  if (totalUsd <= 100) return "$100 Growth Pack";
  if (totalUsd <= 500) return "$500 Scale Pack";
  return "Enterprise Custom / Multi-Pack ($500+)";
}

export function selectInrPack(totalInr: number): string {
  if (totalInr <= 0) return "₹2,000 Starter Pack (Minimum Prepaid)";
  if (totalInr <= 2000) return "₹2,000 Starter Pack";
  if (totalInr <= 8000) return "₹8,000 Growth Pack";
  if (totalInr <= 40000) return "₹40,000 Scale Pack";
  return "Enterprise Custom / Multi-Pack (₹40,000+)";
}

export function calculateOrbitPricing(raw: PricingInputs): PricingBreakdown {
  const calls = clampNonNegative(raw.gatewayCalls);
  const steps = clampNonNegative(raw.durableSteps);
  const sec = clampNonNegative(raw.securityChecks);
  const sbx = clampNonNegative(raw.sandboxRuns);
  const vcpuSecs =
    raw.sandboxVcpuSecs === undefined
      ? RATES_USD.defaultSandboxVcpuSecs
      : clampNonNegative(raw.sandboxVcpuSecs);
  const stg = clampNonNegative(raw.storageGbMonths);

  const gatewayUsd = (calls / 1000) * RATES_USD.gatewayPer1k;
  const stepsUsd = (steps / 1000) * RATES_USD.stepPer1k;
  const securityUsd = (sec / 1000) * RATES_USD.securityPer1k;
  const sandboxUsd =
    sbx * (RATES_USD.sandboxBase + vcpuSecs * RATES_USD.sandboxPerVcpuSec);
  const storageUsd = stg * RATES_USD.storagePerGbMonth;

  const totalUsd = gatewayUsd + stepsUsd + securityUsd + sandboxUsd + storageUsd;
  const totalInr = Math.round(totalUsd * INR_PER_USD);

  return {
    gatewayUsd,
    stepsUsd,
    securityUsd,
    sandboxUsd,
    storageUsd,
    totalUsd,
    totalInr,
    recommendedUsdPack: selectUsdPack(totalUsd),
    recommendedInrPack: selectInrPack(totalInr),
  };
}
