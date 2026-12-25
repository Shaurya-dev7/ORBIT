import { errorResponse } from "./types";

interface RateBucket {
  count: number;
  resetAt: number;
}

const MAX_BUCKETS = 2000;
const buckets = new Map<string, RateBucket>();

export function clearRateLimitForTest(): void {
  buckets.clear();
}

export function getClientIp(req: Request): string {
  const cfIp = req.headers.get("cf-connecting-ip")?.trim();
  if (cfIp) return cfIp;
  const xff = req.headers.get("x-forwarded-for")?.split(",")[0]?.trim();
  if (xff) return xff;
  return "loopback";
}

export function checkRateLimit(
  key: string,
  maxRequests: number,
  windowMs: number,
  nowMs: number = Date.now(),
): { allowed: boolean; retryAfterSecs: number } {
  const existing = buckets.get(key);
  if (!existing || nowMs >= existing.resetAt) {
    if (!existing && buckets.size >= MAX_BUCKETS) {
      const oldestKey = buckets.keys().next().value;
      if (oldestKey) buckets.delete(oldestKey);
    }
    buckets.set(key, { count: 1, resetAt: nowMs + windowMs });
    return { allowed: true, retryAfterSecs: 0 };
  }
  if (existing.count >= maxRequests) {
    const retryAfterSecs = Math.max(1, Math.ceil((existing.resetAt - nowMs) / 1000));
    return { allowed: false, retryAfterSecs };
  }
  existing.count += 1;
  return { allowed: true, retryAfterSecs: 0 };
}

export function rateLimitedResponse(retryAfterSecs: number): Response {
  return new Response(
    JSON.stringify({
      code: "RATE_LIMITED",
      error: "RATE_LIMITED",
      message: `Rate limit exceeded. Retry after ${retryAfterSecs}s.`,
    }),
    {
      status: 429,
      headers: {
        "content-type": "application/json; charset=utf-8",
        "retry-after": String(retryAfterSecs),
        "cache-control": "private, no-store",
        "x-content-type-options": "nosniff",
        "x-robots-tag": "noindex, nofollow",
      },
    },
  );
}

export async function readBodyWithLimit(
  req: Request,
  maxBytes: number,
): Promise<string | Response> {
  const contentLength = Number(req.headers.get("content-length") ?? "");
  if (Number.isFinite(contentLength) && contentLength > maxBytes) {
    return errorResponse(
      "PAYLOAD_TOO_LARGE",
      `Request body exceeds ${maxBytes} byte limit`,
      413,
    );
  }
  const text = await req.text();
  if (new TextEncoder().encode(text).byteLength > maxBytes) {
    return errorResponse(
      "PAYLOAD_TOO_LARGE",
      `Request body exceeds ${maxBytes} byte limit`,
      413,
    );
  }
  return text;
}
