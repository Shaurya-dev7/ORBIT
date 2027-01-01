# ORBIT v1.1.0 Unified Production Deploy Runbook

Exact go-live sequence for **Oracle Cloud Always Free ARM64 (`orbitd` + PostgreSQL 17)** + **Cloudflare Workers (`site`, `cloud`, `admin`)**.

## 1. Oracle Cloud Console Setup
- Create **`VM.Standard.A1.Flex`** (`Ubuntu 24.04 Minimal aarch64`, **`2 OCPUs / 12 GB RAM / 50 GB boot volume`**).
- VCN Security List: allow inbound **`TCP 22`**, **`TCP 80`**, and **`TCP 443`** only (never expose `5432` or `8080`).
- Set a billing budget alert (`₹1` / `$1`).

## 2. Cloudflare DNS
- Add an **`A` record** `api.<domain>` -> Oracle VM Public IP as **DNS only (grey cloud)** so SSE flushes immediately and Caddy manages TLS.
- *(Alternative)* Pass `--tunnel` to `deploy-orbit-v11.sh` if using Cloudflare Tunnel instead of public `80/443`.

## 3. Oracle VM 2-Command Install
```bash
sudo bash deploy/oracle-arm64/setup-oracle-ubuntu.sh
sudo bash deploy/oracle-arm64/deploy-orbit-v11.sh --domain api.<domain>
```
Save the one-time `ORBIT_BOOTSTRAP_ADMIN_KEY` printed by `deploy-orbit-v11.sh`.

## 4. Cloudflare Workers Deploy
```powershell
npx wrangler login
powershell -File deploy\cloudflare\deploy-all.ps1 -Only site -SiteUrl https://<domain>
powershell -File deploy\cloudflare\set-secrets.ps1 -Target all
powershell -File deploy\cloudflare\deploy-all.ps1 -Only cloud -CloudUrl https://app.<domain>
powershell -File deploy\cloudflare\deploy-all.ps1 -Only admin
```

## 5. Custom Domains, Auth & WAF
- Attach Custom Domains in Cloudflare Workers (`<domain>`, `app.<domain>`, `admin.<domain>`).
- Add `https://app.<domain>` and `https://admin.<domain>` to **Neon Auth Trusted Domains**.
- Enable **Cloudflare Access** (MFA/Passkey) on `admin.<domain>`.
- Add a **WAF Skip rule** for `/api/cloud/webhooks/*`.

## 6. Final Live Verification
```powershell
powershell -File deploy\cloudflare\verify-cloudflare.ps1 `
  -SiteUrl https://<domain> `
  -CloudUrl https://app.<domain> `
  -AdminUrl https://admin.<domain> `
  -ApiUrl https://api.<domain>
```
*(No custom domain yet? Omit custom domains and verify the free `*.workers.dev` URLs printed by Wrangler.)*
