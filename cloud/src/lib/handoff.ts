export type CloudHandoffIntent = "login" | "signup" | "credits" | "mcp";
export type CloudHandoffCurrency = "USD" | "INR";
export type CloudHandoffWorkspace = "individual" | "organization";

export interface CloudHandoffState {
  intent?: CloudHandoffIntent;
  pack?: number;
  currency?: CloudHandoffCurrency;
  workspace?: CloudHandoffWorkspace;
  from?: "site";
}

const STORAGE_KEY = "orbit_cloud_handoff_v1";
const ALLOWED_INTENTS = new Set<CloudHandoffIntent>(["login", "signup", "credits", "mcp"]);
const ALLOWED_PACKS = new Set<number>([25, 100, 500, 2000, 8000, 40000]);

/**
 * Parses and validates cross-site handoff query parameters from `site/`.
 * Rejects arbitrary redirect URLs and unknown values to prevent open-redirect or injection bugs.
 */
export function parseHandoffSearch(search: string): CloudHandoffState | null {
  const params = new URLSearchParams(search.startsWith("?") ? search.slice(1) : search);
  const out: CloudHandoffState = {};

  const rawIntent = params.get("intent")?.trim().toLowerCase();
  if (rawIntent && ALLOWED_INTENTS.has(rawIntent as CloudHandoffIntent)) {
    out.intent = rawIntent as CloudHandoffIntent;
  }

  const rawPack = params.get("pack")?.trim();
  if (rawPack && /^\d+$/.test(rawPack)) {
    const num = Number(rawPack);
    if (ALLOWED_PACKS.has(num)) {
      out.pack = num;
    }
  }

  const rawCurrency = params.get("currency")?.trim().toUpperCase();
  if (rawCurrency === "USD" || rawCurrency === "INR") {
    out.currency = rawCurrency;
  }

  const rawWorkspace = params.get("workspace")?.trim().toLowerCase();
  if (rawWorkspace === "org" || rawWorkspace === "organization") {
    out.workspace = "organization";
  } else if (rawWorkspace === "individual") {
    out.workspace = "individual";
  }

  if (params.get("from")?.trim().toLowerCase() === "site") {
    out.from = "site";
  }

  return Object.keys(out).length > 0 ? out : null;
}

export function captureHandoffFromWindow(): CloudHandoffState | null {
  if (typeof window === "undefined") return null;
  const parsed = parseHandoffSearch(window.location.search);
  if (parsed) {
    try {
      window.sessionStorage.setItem(STORAGE_KEY, JSON.stringify(parsed));
    } catch {
      // Ignore storage quota / private mode restrictions
    }
    return parsed;
  }
  return readStoredHandoff();
}

export function readStoredHandoff(): CloudHandoffState | null {
  if (typeof window === "undefined") return null;
  try {
    const raw = window.sessionStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const obj = JSON.parse(raw) as CloudHandoffState;
    return obj && typeof obj === "object" ? obj : null;
  } catch {
    return null;
  }
}

export function clearStoredHandoff(): void {
  if (typeof window === "undefined") return;
  try {
    window.sessionStorage.removeItem(STORAGE_KEY);
  } catch {
    // Ignore
  }
}
