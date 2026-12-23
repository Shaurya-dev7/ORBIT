# Cloudflare Workers & Zero Trust Setup Checklist

Deploy `site/` (`orbit-marketing-site`), `cloud/` (`orbit-cloud-portal`), and `admin/` (`orbit-admin-console`) to Cloudflare Workers with Static Assets.

---

## 1. Worker Secrets (`wrangler secret put`)
> **Never expose server secrets as `VITE_*` build-time variables.** Set all secrets via `wrangler secret put` after deploying or before cutover.

### `cloud/` (`orbit-cloud-portal`)
```bash
cd cloud
npx wrangler secret put ORBIT_API_BASE_URL          # e.g. https://api.orbitkernel.dev
npx wrangler secret put ORBIT_ADMIN_API_KEY         # Bootstrap/admin key matching orbitd
npx wrangler secret put NEON_AUTH_BASE_URL          # Neon Managed Better Auth URL
npx wrangler secret put NEON_AUTH_JWKS_URL          # Neon JWKS endpoint
npx wrangler secret put RAZORPAY_KEY_ID
npx wrangler secret put RAZORPAY_KEY_SECRET
npx wrangler secret put RAZORPAY_WEBHOOK_SECRET
npx wrangler secret put DODO_API_KEY
npx wrangler secret put DODO_WEBHOOK_SECRET
npx wrangler secret put RESEND_API_KEY
npx wrangler secret put EMAIL_FROM                  # e.g. ORBIT Cloud <noreply@orbitkernel.dev>
npx wrangler secret put FOUNDER_ALERT_EMAIL
```

### `admin/` (`orbit-admin-console`)
```bash
cd admin
npx wrangler secret put ORBIT_API_BASE_URL          # e.g. https://api.orbitkernel.dev
npx wrangler secret put ORBIT_ADMIN_API_KEY         # Same admin key matching orbitd
npx wrangler secret put NEON_AUTH_BASE_URL
npx wrangler secret put NEON_AUTH_JWKS_URL
npx wrangler secret put ADMIN_EMAILS                # Comma-separated allowlist
npx wrangler secret put REQUIRE_CF_ACCESS           # Set to "1" in production
npx wrangler secret put CF_ACCESS_TEAM_DOMAIN       # e.g. https://<team>.cloudflareaccess.com
npx wrangler secret put CF_ACCESS_AUD               # Application Audience (AUD) tag
```

---

## 2. Mandatory WAF Skip Rule for Payment Webhooks
Cloudflare Bot Fight Mode / Managed Challenges will block Razorpay and Dodo webhook POSTs unless explicitly skipped:
1. Open **Cloudflare Dashboard -> Security -> WAF -> Custom rules**.
2. Create rule **`Skip WAF for ORBIT Payment Webhooks`**:
   - Expression:
     `(http.request.uri.path eq "/api/cloud/webhooks/razorpay") or (http.request.uri.path eq "/api/cloud/webhooks/dodo")`
   - Action: **Skip** (All remaining custom rules, Super Bot Fight Mode, Managed Rules).
   - Security remains enforced inside `cloud/worker/` via HMAC-SHA256 (`X-Razorpay-Signature`) and Standard Webhooks (`webhook-signature`) verification.

---

## 3. Cloudflare Access Zero Trust Policy (`admin.yourdomain.com`)
Protect `admin` with hardware-backed Passkey / MFA before requests ever hit `admin/worker/index.ts`:
1. Open **Zero Trust -> Access -> Applications -> Add an application (Self-hosted)**.
2. Domain: `admin.<yourdomain>`
3. Policy: **Allow** only your founder/operator email(s) AND require **MFA / Hardware Passkey (FIDO2)** (`Authentication Method: Hardware Key / WebAuthn`).
4. Copy the **Application Audience (AUD) Tag** into `CF_ACCESS_AUD` and set `REQUIRE_CF_ACCESS=1`.

---

## 4. Neon Managed Better Auth Trusted Domains
Whitelist your production origins in Neon Auth so session cookies and redirects succeed:
```bash
neon neon-auth domain add https://app.<yourdomain> --branch <branch-id>
neon neon-auth domain add https://admin.<yourdomain> --branch <branch-id>
```

---

## 5. Cron Trigger & `/api/mcp` Streamable HTTP Proxy Check
`cloud/wrangler.jsonc` declares `"crons": ["*/10 * * * *"]`. After `npx wrangler deploy`:
1. Open **Workers & Pages -> `orbit-cloud-portal` -> Settings -> Triggers -> Cron Triggers** and confirm `*/10 * * * *` is active so low-balance threshold alerts (`< $2.00`) dispatch automatically via Resend.
2. Verify `POST https://app.<yourdomain>/api/mcp` routes through `cloud/worker/index.ts` -> `${ORBIT_API_BASE_URL}/v1/mcp` cleanly (unauthenticated returns `401 ORBIT_API_KEY_REQUIRED` + `WWW-Authenticate: Bearer realm="ORBIT"`, valid `Bearer orb_...` returns JSON-RPC `initialize`).
