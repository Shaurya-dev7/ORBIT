export type DisplayUnit = "coins" | "usd" | "inr";

export const NANO_USD_PER_USD = 1_000_000_000;
export const COINS_PER_USD = 1_000;
export const NANO_USD_PER_COIN = 1_000_000;

export function nanoUsdToUsd(nanoUsd: number): number {
  return nanoUsd / NANO_USD_PER_USD;
}

export function nanoUsdToCoins(nanoUsd: number): number {
  return nanoUsd / NANO_USD_PER_COIN;
}

export function formatMoney(
  nanoUsd: number,
  unit: DisplayUnit,
  inrPerUsd = 92.83,
  compact = false,
): string {
  const abs = Math.abs(nanoUsd);
  const sign = nanoUsd < 0 ? "-" : "";

  if (unit === "coins") {
    const coins = abs / NANO_USD_PER_COIN;
    if (coins === 0) return "0 Coins";
    if (compact && coins >= 1_000_000) {
      return `${sign}${(coins / 1_000_000).toFixed(2)}M Coins`;
    }
    if (!Number.isInteger(coins)) {
      return `${sign}${coins.toLocaleString("en-US", {
        minimumFractionDigits: 1,
        maximumFractionDigits: 1,
      })} Coins`;
    }
    return `${sign}${coins.toLocaleString("en-US")} Coins`;
  }

  if (unit === "inr") {
    const inr = (abs / NANO_USD_PER_USD) * inrPerUsd;
    if (inr > 0 && inr < 0.01) {
      return `${sign}₹${inr.toFixed(4)}`;
    }
    return `${sign}₹${inr.toLocaleString("en-IN", {
      minimumFractionDigits: 2,
      maximumFractionDigits: 2,
    })}`;
  }

  const usd = abs / NANO_USD_PER_USD;
  if (usd > 0 && usd < 0.01) {
    return `${sign}$${usd.toFixed(4)}`;
  }
  return `${sign}$${usd.toLocaleString("en-US", {
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  })}`;
}

export function formatSignedMoney(
  nanoUsd: number,
  unit: DisplayUnit,
  inrPerUsd = 92.83,
): string {
  if (nanoUsd > 0) return `+${formatMoney(nanoUsd, unit, inrPerUsd)}`;
  return formatMoney(nanoUsd, unit, inrPerUsd);
}

export function formatTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return n.toLocaleString("en-US");
}
