import type { BillingInvoiceDto } from "./types";

export interface StrictNumberOptions {
  min?: number;
  max?: number;
  integer?: boolean;
  label?: string;
}

export type StrictNumberResult =
  | { ok: true; value: number }
  | { ok: false; error: string };

/**
 * Strictly parses a numeric form input string.
 * Rejects empty/whitespace strings (`""` must NEVER coerce to `0`), `NaN`,
 * non-finite values, out-of-range numbers, and non-integers when requested.
 */
export function parseStrictNumber(
  raw: string,
  opts: StrictNumberOptions = {},
): StrictNumberResult {
  const label = opts.label ?? "Value";
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return { ok: false, error: `${label} is required.` };
  }
  const num = Number(trimmed);
  if (!Number.isFinite(num)) {
    return { ok: false, error: `${label} must be a valid finite number.` };
  }
  if (opts.integer && !Number.isInteger(num)) {
    return { ok: false, error: `${label} must be a whole integer.` };
  }
  if (opts.min !== undefined && num < opts.min) {
    return { ok: false, error: `${label} must be >= ${opts.min}.` };
  }
  if (opts.max !== undefined && num > opts.max) {
    return { ok: false, error: `${label} must be <= ${opts.max}.` };
  }
  return { ok: true, value: num };
}

/**
 * Returns true only for loopback hostnames so local dev bypass controls stay
 * hidden on every non-loopback production origin.
 */
export function isLoopbackHostname(hostname: string): boolean {
  const norm = hostname.trim().toLowerCase();
  return norm === "localhost" || norm === "127.0.0.1" || norm === "[::1]" || norm === "::1";
}

/**
 * RFC-4180 CSV cell escaping with spreadsheet formula-injection neutralization
 * (prefixes leading `=`, `+`, `-`, `@`, `\t`, or `\r` with `'`).
 */
export function csvCell(raw: unknown): string {
  let s = raw === null || raw === undefined ? "" : String(raw);
  if (/^[=+\-@\t\r]/.test(s)) {
    s = `'${s}`;
  }
  if (/[",\r\n]/.test(s)) {
    return `"${s.replace(/"/g, '""')}"`;
  }
  return s;
}

/**
 * Builds an RFC-4180, formula-injection-safe CSV string for sequential FY GST invoices.
 */
export function buildInvoicesCsv(invoices: BillingInvoiceDto[]): string {
  const headers = [
    "invoice_number",
    "fy_code",
    "tenant_id",
    "document_kind",
    "tax_mode",
    "currency",
    "taxable_minor_units",
    "cgst_minor_units",
    "sgst_minor_units",
    "igst_minor_units",
    "total_minor_units",
    "total_major",
    "sac_code",
    "reverse_charge",
    "place_of_supply",
    "provider",
    "external_ref",
    "issued_at",
  ];
  const lines = [headers.join(",")];
  for (const inv of invoices) {
    lines.push(
      [
        inv.invoice_number,
        inv.fy_code,
        inv.tenant_id,
        inv.document_kind,
        inv.tax_mode,
        inv.currency,
        inv.taxable_minor_units,
        inv.cgst_minor_units,
        inv.sgst_minor_units,
        inv.igst_minor_units,
        inv.total_minor_units,
        (inv.total_minor_units / 100).toFixed(2),
        inv.sac_code,
        inv.reverse_charge,
        inv.place_of_supply,
        inv.provider,
        inv.external_ref,
        inv.issued_at,
      ]
        .map(csvCell)
        .join(","),
    );
  }
  return lines.join("\r\n");
}

/**
 * Returns true only when a Worker Card has at least one tracked risk class
 * and every tracked risk class is already quarantined.
 */
export function isCardFullyQuarantined(
  trustTiers: Record<string, string> | undefined | null,
): boolean {
  const entries = Object.values(trustTiers ?? {});
  return entries.length > 0 && entries.every((t) => t === "quarantined");
}

/**
 * Canonical PATCH body for recording license EULA acceptance (`AdminUpdateEnterpriseLicenseRequest`).
 */
export const EULA_ACCEPTANCE_PAYLOAD = { eula_accepted: true } as const;

export interface ServerEnvBadge {
  label: string;
  tone: "ok" | "warn" | "neutral";
  title: string;
}

/**
 * Classifies the connected `orbitd` storage backend into an explicit environment safety badge
 * so operators never confuse a local SQLite daemon with production PostgreSQL.
 */
export function formatServerEnvBadge(
  storageBackend: string | undefined | null,
): ServerEnvBadge {
  const norm = (storageBackend ?? "").trim().toLowerCase();
  if (norm.includes("postgres")) {
    return {
      label: "PROD · POSTGRES",
      tone: "ok",
      title: `Connected to PostgreSQL backend (${storageBackend})`,
    };
  }
  if (norm.includes("sqlite")) {
    return {
      label: "LOCAL · SQLITE",
      tone: "warn",
      title: `Connected to local SQLite backend (${storageBackend})`,
    };
  }
  return {
    label: norm ? norm.toUpperCase() : "CONNECTING",
    tone: "neutral",
    title: storageBackend ? `Storage backend: ${storageBackend}` : "Waiting for system vitals",
  };
}
