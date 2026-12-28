export interface NeonSessionUser {
  id?: string;
  email: string;
  name?: string;
  image?: string;
  provider?: string;
}

export interface NeonAuthResult {
  token: string;
  email?: string;
  user?: NeonSessionUser;
}

export interface BootstrapAuthOutcome {
  status: "authenticated" | "unauthenticated" | "diagnostic_error";
  result?: NeonAuthResult;
  diagnosticMessage?: string;
}

const verifierExchangeCache = new Map<string, Promise<BootstrapAuthOutcome>>();

export function clearVerifierCacheForTest(): void {
  verifierExchangeCache.clear();
}

function cleanBase(url: string): string {
  return url.replace(/\/+$/, "");
}

export function resolveClientAuthBase(authBaseUrl?: string): string {
  if (typeof window !== "undefined" && window.location?.origin) {
    return `${window.location.origin}/api/neon-auth`;
  }
  return cleanBase(authBaseUrl || "/api/neon-auth");
}

function readOAuthCallbackParams(): {
  verifier: string | null;
  hasCallbackParams: boolean;
  oauthError: string | null;
} {
  if (typeof window === "undefined") {
    return { verifier: null, hasCallbackParams: false, oauthError: null };
  }
  const params = new URLSearchParams(window.location.search);
  const verifier = params.get("neon_auth_session_verifier");
  const code = params.get("code");
  const state = params.get("state");
  const oauthError = params.get("error_description") || params.get("error");
  return {
    verifier,
    hasCallbackParams: Boolean(
      verifier ||
        code ||
        state ||
        window.location.pathname === "/auth/callback" ||
        window.location.pathname === "/app/auth/callback",
    ),
    oauthError,
  };
}

export function stripOAuthCallbackParamsFromUrl(): void {
  if (typeof window === "undefined") return;
  const url = new URL(window.location.href);
  let changed = false;
  for (const key of ["neon_auth_session_verifier", "code", "state", "error", "error_description"]) {
    if (url.searchParams.has(key)) {
      url.searchParams.delete(key);
      changed = true;
    }
  }
  if (url.pathname === "/app/auth/callback") {
    url.pathname = "/app/";
    changed = true;
  } else if (url.pathname === "/auth/callback") {
    url.pathname = "/";
    changed = true;
  }
  if (changed) {
    window.history.replaceState({}, "", `${url.pathname}${url.search}${url.hash}`);
  }
}

export async function fetchJwtFromTokenEndpoint(authBaseUrl?: string): Promise<string | null> {
  const base = resolveClientAuthBase(authBaseUrl);
  try {
    const res = await fetch(`${base}/token`, {
      method: "GET",
      credentials: "include",
    });
    if (!res.ok) return null;
    const data = (await res.json().catch(() => ({}))) as { token?: string };
    return typeof data.token === "string" && data.token.includes(".") ? data.token : null;
  } catch {
    return null;
  }
}

async function runBootstrapAuthSession(
  authBaseUrl?: string,
  verifier: string | null = null,
  hasCallbackParams = false,
): Promise<BootstrapAuthOutcome> {
  if (!authBaseUrl && typeof window === "undefined") {
    return { status: "unauthenticated" };
  }

  const base = resolveClientAuthBase(authBaseUrl);
  const getSessionUrl = new URL(`${base}/get-session`);
  if (verifier) {
    getSessionUrl.searchParams.set("neon_auth_session_verifier", verifier);
  }

  let sessionUser: NeonSessionUser | undefined;
  let headerJwt: string | null = null;
  let sessionDiag = "";

  try {
    const sessRes = await fetch(getSessionUrl.toString(), {
      method: "GET",
      credentials: "include",
      headers: {
        "x-force-fetch": "true",
      },
    });
    headerJwt = sessRes.headers.get("set-auth-jwt");
    if (sessRes.ok) {
      const sessData = (await sessRes.json().catch(() => null)) as {
        user?: {
          id?: string;
          email?: string;
          name?: string;
          image?: string;
        };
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
    (sessionUser ? await fetchJwtFromTokenEndpoint(base) : null) ||
    (typeof window !== "undefined" ? localStorage.getItem("orbit_cloud_jwt") : null);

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
    return {
      status: "diagnostic_error",
      diagnosticMessage:
        `OAuth session exchange failed (${sessionDiag || "missing JWT"}). Ensure this origin (` +
        (typeof window !== "undefined" ? window.location.origin : "localhost") +
        ") is enabled in Neon Auth Trusted Domains and cookies are allowed.",
    };
  }

  return { status: "unauthenticated" };
}

/**
 * Exchanges any OAuth `neon_auth_session_verifier` via `/get-session` FIRST
 * (deduplicated across React StrictMode double-mounts), then extracts the Ed25519
 * Bearer JWT from either `set-auth-jwt` header or `/token`.
 */
export async function bootstrapAuthSession(
  authBaseUrl?: string,
): Promise<BootstrapAuthOutcome> {
  const { verifier, hasCallbackParams, oauthError } = readOAuthCallbackParams();
  if (oauthError) {
    return {
      status: "diagnostic_error",
      diagnosticMessage: `OAuth provider returned an error: ${oauthError}`,
    };
  }

  if (verifier) {
    const existing = verifierExchangeCache.get(verifier);
    if (existing) {
      return existing;
    }
    const inflight = runBootstrapAuthSession(authBaseUrl, verifier, hasCallbackParams);
    verifierExchangeCache.set(verifier, inflight);
    return inflight;
  }

  return runBootstrapAuthSession(authBaseUrl, null, hasCallbackParams);
}

export async function restoreNeonSessionJwt(authBaseUrl: string): Promise<NeonAuthResult | null> {
  const out = await bootstrapAuthSession(authBaseUrl);
  return out.status === "authenticated" && out.result ? out.result : null;
}

async function readErrorDetail(res: Response): Promise<string> {
  const text = await res.text().catch(() => "");
  if (!text) return "";
  try {
    const parsed = JSON.parse(text) as { message?: string; error?: string };
    return parsed.message || parsed.error || text.slice(0, 240);
  } catch {
    return text.slice(0, 240);
  }
}

export async function startSocialSignIn(
  authBaseUrl: string,
  provider: "google" | "github",
): Promise<void> {
  // Route through the same-origin /api/neon-auth proxy so session_challenge cookies
  // land on the exact same origin as get-session?neon_auth_session_verifier=...
  const base = resolveClientAuthBase(authBaseUrl);
  const callbackURL = `${window.location.origin}/app/auth/callback`;
  const res = await fetch(`${base}/sign-in/social`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ provider, callbackURL }),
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

export class EmailVerificationRequiredError extends Error {
  readonly email: string;
  constructor(email: string, message?: string) {
    super(message ?? "Email verification code required.");
    this.name = "EmailVerificationRequiredError";
    this.email = email;
  }
}

export async function verifyEmailOtp(
  authBaseUrl: string,
  email: string,
  otp: string,
  password?: string,
): Promise<NeonAuthResult> {
  const base = resolveClientAuthBase(authBaseUrl);
  const trimmedEmail = email.trim();
  const res = await fetch(`${base}/email-otp/verify-email`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: trimmedEmail, otp: otp.trim() }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    token?: string;
    user?: { id?: string; email?: string; name?: string; image?: string };
    message?: string;
    error?: string;
  };
  if (!res.ok) {
    throw new Error(data.message ?? data.error ?? `Verification failed (${res.status})`);
  }
  const headerJwt = res.headers.get("set-auth-jwt");
  let token =
    headerJwt ||
    (await fetchJwtFromTokenEndpoint(base)) ||
    (typeof data.token === "string" && data.token.includes(".") ? data.token : null);
  if (!token && password) {
    return signInWithEmail(authBaseUrl, trimmedEmail, password);
  }
  if (!token) {
    throw new Error("Email verified! Please click Sign In With Email to continue.");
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

export async function resendVerificationOtp(authBaseUrl: string, email: string): Promise<void> {
  const base = resolveClientAuthBase(authBaseUrl);
  const res = await fetch(`${base}/email-otp/send-verification-otp`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: email.trim(), type: "email-verification" }),
  });
  if (!res.ok) {
    const detail = await readErrorDetail(res);
    throw new Error(detail ? `Could not resend code: ${detail}` : `Could not resend code (${res.status})`);
  }
}

export async function signInWithEmail(
  authBaseUrl: string,
  email: string,
  password: string,
): Promise<NeonAuthResult> {
  const base = resolveClientAuthBase(authBaseUrl);
  const res = await fetch(`${base}/sign-in/email`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: email.trim(), password }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    token?: string;
    user?: { id?: string; email?: string; name?: string; image?: string };
    message?: string;
    code?: string;
  };
  if (!res.ok) {
    const msg = (data.message ?? "").toLowerCase();
    if (
      res.status === 403 &&
      (msg.includes("verif") || data.code === "EMAIL_NOT_VERIFIED")
    ) {
      throw new EmailVerificationRequiredError(email.trim(), data.message);
    }
    throw new Error(data.message ?? `Sign-in failed (${res.status})`);
  }
  const headerJwt = res.headers.get("set-auth-jwt");
  const token =
    headerJwt ||
    (await fetchJwtFromTokenEndpoint(base)) ||
    (typeof data.token === "string" && data.token.includes(".") ? data.token : null);
  if (!token) {
    throw new Error("Signed in, but could not retrieve JWT from Neon Auth (/token).");
  }
  const emailVal = data.user?.email ?? email.trim();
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

export async function signUpWithEmail(
  authBaseUrl: string,
  name: string,
  email: string,
  password: string,
): Promise<NeonAuthResult> {
  const base = resolveClientAuthBase(authBaseUrl);
  const trimmedEmail = email.trim();
  const displayName = name.trim() || trimmedEmail.split("@")[0] || "ORBIT User";
  const res = await fetch(`${base}/sign-up/email`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ name: displayName, email: trimmedEmail, password }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    token?: string;
    user?: { id?: string; email?: string; name?: string; image?: string; emailVerified?: boolean };
    message?: string;
  };
  if (!res.ok) {
    throw new Error(data.message ?? `Sign-up failed (${res.status})`);
  }
  const headerJwt = res.headers.get("set-auth-jwt");
  const token =
    headerJwt ||
    (await fetchJwtFromTokenEndpoint(base)) ||
    (typeof data.token === "string" && data.token.includes(".") ? data.token : null);
  if (!token) {
    // Neon Auth creates unverified accounts without issuing a JWT until the email OTP is verified.
    throw new EmailVerificationRequiredError(
      trimmedEmail,
      `We sent a verification code to ${trimmedEmail}. Enter it below to finish creating your account.`,
    );
  }
  const emailVal = data.user?.email ?? trimmedEmail;
  return {
    token,
    email: emailVal,
    user: {
      id: data.user?.id,
      email: emailVal,
      name: data.user?.name ?? displayName,
      image: data.user?.image,
      provider: "email",
    },
  };
}

export async function signOutNeon(authBaseUrl?: string): Promise<void> {
  const base = resolveClientAuthBase(authBaseUrl);
  await fetch(`${base}/sign-out`, {
    method: "POST",
    credentials: "include",
  }).catch(() => undefined);
}
