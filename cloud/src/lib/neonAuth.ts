export interface NeonAuthResult {
  token: string;
  email?: string;
}

function cleanBase(url: string): string {
  return url.replace(/\/+$/, "");
}

async function fetchJwtFromSession(base: string): Promise<string | null> {
  try {
    const res = await fetch(`${base}/token`, {
      method: "GET",
      credentials: "include",
    });
    if (!res.ok) return null;
    const data = (await res.json().catch(() => ({}))) as { token?: string };
    return typeof data.token === "string" && data.token.length > 10 ? data.token : null;
  } catch {
    return null;
  }
}

export async function restoreNeonSessionJwt(authBaseUrl: string): Promise<NeonAuthResult | null> {
  const base = cleanBase(authBaseUrl);
  const token = await fetchJwtFromSession(base);
  if (!token) return null;
  try {
    const sessRes = await fetch(`${base}/get-session`, {
      method: "GET",
      credentials: "include",
    });
    if (sessRes.ok) {
      const sessData = (await sessRes.json().catch(() => ({}))) as {
        user?: { email?: string };
      };
      return { token, email: sessData.user?.email };
    }
  } catch {
    // Token alone is sufficient for Worker JWKS verification
  }
  return { token };
}

export async function startSocialSignIn(
  authBaseUrl: string,
  provider: "google" | "github",
): Promise<void> {
  const base = cleanBase(authBaseUrl);
  const callbackURL = `${window.location.origin}/`;
  const res = await fetch(`${base}/sign-in/social`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ provider, callbackURL }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    url?: string;
    message?: string;
  };
  if (!res.ok || !data.url) {
    throw new Error(data.message ?? `${provider} sign-in failed (${res.status})`);
  }
  window.location.href = data.url;
}

export async function signInWithEmail(
  authBaseUrl: string,
  email: string,
  password: string,
): Promise<NeonAuthResult> {
  const base = cleanBase(authBaseUrl);
  const res = await fetch(`${base}/sign-in/email`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: email.trim(), password }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    token?: string;
    user?: { email?: string };
    message?: string;
  };
  if (!res.ok) {
    throw new Error(data.message ?? `Sign-in failed (${res.status})`);
  }
  const headerJwt = res.headers.get("set-auth-jwt");
  const token =
    headerJwt ||
    (await fetchJwtFromSession(base)) ||
    (typeof data.token === "string" && data.token.includes(".") ? data.token : null);
  if (!token) {
    throw new Error("Signed in, but could not retrieve JWT from Neon Auth (/token).");
  }
  return { token, email: data.user?.email ?? email.trim() };
}

export async function signUpWithEmail(
  authBaseUrl: string,
  name: string,
  email: string,
  password: string,
): Promise<NeonAuthResult> {
  const base = cleanBase(authBaseUrl);
  const res = await fetch(`${base}/sign-up/email`, {
    method: "POST",
    credentials: "include",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      name: name.trim() || email.trim().split("@")[0] || "ORBIT User",
      email: email.trim(),
      password,
    }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    token?: string;
    user?: { email?: string };
    message?: string;
  };
  if (!res.ok) {
    throw new Error(data.message ?? `Sign-up failed (${res.status})`);
  }
  const headerJwt = res.headers.get("set-auth-jwt");
  const token =
    headerJwt ||
    (await fetchJwtFromSession(base)) ||
    (typeof data.token === "string" && data.token.includes(".") ? data.token : null);
  if (!token) {
    throw new Error("Account created, but could not retrieve JWT from Neon Auth (/token).");
  }
  return { token, email: data.user?.email ?? email.trim() };
}

export async function signOutNeon(authBaseUrl: string): Promise<void> {
  const base = cleanBase(authBaseUrl);
  try {
    await fetch(`${base}/sign-out`, {
      method: "POST",
      credentials: "include",
    });
  } catch {
    // Ignore network error on sign-out
  }
}
