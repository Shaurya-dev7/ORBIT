export interface AdminNeonSessionUser {
  id?: string;
  email: string;
  name?: string;
  image?: string;
  provider?: string;
}

export interface AdminNeonAuthResult {
  token: string;
  email?: string;
  user?: AdminNeonSessionUser;
}

export interface AdminBootstrapAuthOutcome {
  status: "authenticated" | "unauthenticated" | "diagnostic_error";
  result?: AdminNeonAuthResult;
  diagnosticMessage?: string;
}

const verifierExchangeCache = new Map<string, Promise<AdminBootstrapAuthOutcome>>();

export function clearVerifierCacheForTest(): void {
  verifierExchangeCache.clear();
}

export function resolveAdminAuthBase(): string {
  if (typeof window !== "undefined" && window.location?.origin) {
    return `${window.location.origin}/api/neon-auth`;
  }
  return "/api/neon-auth";
}

export function readOAuthCallbackState(): {
  verifier: string | null;
  hasCallbackParams: boolean;
  oauthError: string | null;
} {
  if (typeof window === "undefined" || !window.location) {
    return { verifier: null, hasCallbackParams: false, oauthError: null };
  }
  const search = typeof window.location.search === "string" ? window.location.search : "";
  const pathname = typeof window.location.pathname === "string" ? window.location.pathname : "/";
  const params = new URLSearchParams(search);
  const verifier = params.get("neon_auth_session_verifier");
  const code = params.get("code");
  const state = params.get("state");
  const oauthError = params.get("error_description") || params.get("error");
  return {
    verifier,
    hasCallbackParams: Boolean(
      verifier || code || state || pathname === "/auth/callback",
    ),
    oauthError,
  };
}

export function stripOAuthCallbackParamsFromUrl(): void {
  if (typeof window === "undefined" || !window.location?.href || !window.history) return;
  const url = new URL(window.location.href);
  let changed = false;
  for (const key of ["neon_auth_session_verifier", "code", "state", "error", "error_description"]) {
    if (url.searchParams.has(key)) {
      url.searchParams.delete(key);
      changed = true;
    }
  }
  if (url.pathname === "/auth/callback") {
    url.pathname = "/";
    changed = true;
  }
  if (changed) {
    window.history.replaceState({}, "", `${url.pathname}${url.search}${url.hash}`);
  }
}

async function readErrorDetail(res: Response): Promise<string> {
  const text = await res.text().catch(() => "");
  if (!text) return "";
  try {
    const parsed = JSON.parse(text) as { message?: string; error?: string; code?: string };
    if (parsed.code === "NEON_AUTH_NOT_CONFIGURED") {
      return "NEON_AUTH_NOT_CONFIGURED: Neon Auth is not configured for this server.";
    }
    return parsed.message || parsed.error || text.slice(0, 240);
  } catch {
    return text.slice(0, 240);
  }
}

async function fetchJwtFromTokenEndpoint(base: string): Promise<string | null> {
  try {
    const res = await fetch(`${base}/token`, {
      method: "GET",
      credentials: "include",
      signal: AbortSignal.timeout(10_000),
    });
    if (!res.ok) return null;
    const data = (await res.json().catch(() => ({}))) as { token?: string; jwt?: string };
    const tok = data.token ?? data.jwt ?? "";
    return typeof tok === "string" && tok.includes(".") ? tok : null;
  } catch {
    return null;
  }
}

async function runGetSession(
  verifier: string | null,
  hasCallbackParams: boolean,
): Promise<AdminBootstrapAuthOutcome> {
  const base = resolveAdminAuthBase();
  const getSessionUrl = verifier
    ? `${base}/get-session?neon_auth_session_verifier=${encodeURIComponent(verifier)}`
    : `${base}/get-session`;

  let sessionUser: AdminNeonSessionUser | undefined;
  let headerJwt: string | null = null;
  let sessionDiag = "";

  try {
    const sessRes = await fetch(getSessionUrl, {
      method: "GET",
      credentials: "include",
      headers: {
        "x-force-fetch": "true",
      },
      signal: AbortSignal.timeout(10_000),
    });
    headerJwt = sessRes.headers.get("set-auth-jwt");
    if (sessRes.ok) {
      const sessData = (await sessRes.json().catch(() => null)) as {
        user?: { id?: string; email?: string; name?: string; image?: string };
        session?: { providerId?: string };
      } | null;
      if (sessData?.user?.email) {
        sessionUser = {
          id: sessData.user.id,
          email: sessData.user.email,
          name: sessData.user.name,
          image: sessData.user.image,
          provider: sessData.session?.providerId,
        };
      } else {
        sessionDiag = "get-session returned 200 with null session";
      }
    } else {
      const detail = await readErrorDetail(sessRes);
      sessionDiag = `get-session returned HTTP ${sessRes.status}${detail ? `: ${detail}` : ""}`;
    }
  } catch (err) {
    sessionDiag = `get-session network error: ${err instanceof Error ? err.message : "unknown"}`;
  }

  // Avoid spurious 401 calls to /api/neon-auth/token when /get-session confirms no active session.
  const hasHeaderJwt = Boolean(headerJwt && headerJwt.includes("."));
  if (!sessionUser && !hasHeaderJwt && !verifier && !hasCallbackParams) {
    return { status: "unauthenticated" };
  }

  const token =
    (hasHeaderJwt ? headerJwt : null) ||
    (sessionUser ? await fetchJwtFromTokenEndpoint(base) : null);

  if (token && (sessionUser || !hasCallbackParams)) {
    stripOAuthCallbackParamsFromUrl();
    return {
      status: "authenticated",
      result: {
        token,
        email: sessionUser?.email,
        user: sessionUser,
      },
    };
  }

  if (hasCallbackParams) {
    const origin =
      typeof window !== "undefined" && window.location?.origin
        ? window.location.origin
        : "localhost";
    return {
      status: "diagnostic_error",
      diagnosticMessage:
        `OAuth session exchange failed (${sessionDiag || "missing JWT"}). ` +
        `Ensure ${origin} is enabled in Neon Auth Trusted Domains and cookies are allowed.`,
    };
  }

  return { status: "unauthenticated" };
}

/**
 * Exchanges a one-time OAuth `neon_auth_session_verifier` via same-origin
 * `/api/neon-auth/get-session` (deduplicated across React StrictMode double-mounts).
 */
export async function exchangeSessionVerifier(
  verifier: string,
): Promise<AdminBootstrapAuthOutcome> {
  const existing = verifierExchangeCache.get(verifier);
  if (existing) {
    return existing;
  }
  const inflight = runGetSession(verifier, true);
  verifierExchangeCache.set(verifier, inflight);
  return inflight;
}

/**
 * Fetches a fresh short-lived Neon Auth JWT strictly into memory (never localStorage).
 */
export async function fetchAdminSessionJwt(): Promise<string | null> {
  const outcome = await runGetSession(null, false);
  return outcome.status === "authenticated" && outcome.result
    ? outcome.result.token
    : null;
}

export async function signInWithEmail(
  email: string,
  password: string,
): Promise<AdminNeonAuthResult> {
  const base = resolveAdminAuthBase();
  const trimmedEmail = email.trim();
  const res = await fetch(`${base}/sign-in/email`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: trimmedEmail, password }),
    signal: AbortSignal.timeout(15_000),
  });
  const data = (await res.json().catch(() => ({}))) as {
    token?: string;
    user?: { id?: string; email?: string; name?: string; image?: string };
    message?: string;
    error?: string;
    code?: string;
  };
  if (!res.ok) {
    if (data.code === "NEON_AUTH_NOT_CONFIGURED") {
      throw new Error(
        "NEON_AUTH_NOT_CONFIGURED: Configure VITE_NEON_AUTH_URL in admin/.env.local and NEON_AUTH_BASE_URL in admin/.dev.vars.",
      );
    }
    throw new Error(data.message ?? data.error ?? `Sign-in failed (${res.status})`);
  }
  const headerJwt = res.headers.get("set-auth-jwt");
  const token =
    (headerJwt && headerJwt.includes(".") ? headerJwt : null) ||
    (await fetchJwtFromTokenEndpoint(base)) ||
    (typeof data.token === "string" && data.token.includes(".") ? data.token : null);
  if (!token) {
    throw new Error("Signed in, but could not retrieve JWT from Neon Auth (/token).");
  }
  const emailVal = data.user?.email ?? trimmedEmail;
  return {
    token,
    email: emailVal,
    user: {
      id: data.user?.id,
      email: emailVal,
      name: data.user?.name,
      image: data.user?.image,
      provider: "email",
    },
  };
}

export async function startSocialSignIn(provider: "google" | "github"): Promise<void> {
  const base = resolveAdminAuthBase();
  const callbackURL = `${window.location.origin}/auth/callback`;
  const res = await fetch(`${base}/sign-in/social`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ provider, callbackURL }),
    signal: AbortSignal.timeout(15_000),
  });
  if (!res.ok) {
    const detail = await readErrorDetail(res);
    throw new Error(
      detail
        ? `${provider} sign-in failed (${res.status}): ${detail}`
        : `${provider} sign-in failed (${res.status})`,
    );
  }
  const data = (await res.json().catch(() => ({}))) as {
    url?: string;
    message?: string;
  };
  if (!data.url) {
    throw new Error(data.message ?? `${provider} sign-in did not return an OAuth redirect URL`);
  }
  window.location.href = data.url;
}

export async function signOutAdmin(): Promise<void> {
  const base = resolveAdminAuthBase();
  await fetch(`${base}/sign-out`, {
    method: "POST",
    credentials: "include",
    signal: AbortSignal.timeout(8_000),
  }).catch(() => undefined);
}
