# Local Self-Test Guide (ORBIT Cloud + God-Mode Admin + Live Agent)

Run the entire ORBIT stack locally with zero external cloud or payment accounts required.

## 1. Start the 3-Service Local Stack

From the repository root (`D:\Projects\ORBIT`):

```powershell
.\scripts\dev-stack.ps1
```

This script:
1. Ensures `target/release/orbitd.exe` is built.
2. Reads `ORBIT_ADMIN_API_KEY` from `cloud/.dev.vars` (or provisions a local key into `cloud/.dev.vars` and `admin/.dev.vars` without printing raw secrets).
3. Sets `ORBIT_REQUIRE_TENANT_BYOK=1`, `ORBIT_ENFORCE_CREDITS=1`, `ORBIT_DATA_DIR=target/local_self_test`, and `--auth-mode api_key`.
4. Launches:
   - **ORBIT Kernel + Ops UI**: `http://127.0.0.1:8080`
   - **ORBIT Cloud Portal**: `http://127.0.0.1:5173`
   - **God-Mode Admin Console**: `http://127.0.0.1:5174` (loopback `ADMIN_DEV_AUTH_BYPASS=1` enabled for local testing, or configure `ADMIN_EMAILS` with your Neon Auth email)

Pass `-NoSpawnVite` if you prefer to run the two Vite dev servers manually in separate tabs.

## 2. Test the Full Lifecycle

1. **Onboard & Mint a Key (`http://127.0.0.1:5173`):**
   - Complete Individual DPDP onboarding.
   - Add a provider BYOK key under **Provider Keys** (e.g., OpenAI, NVIDIA NIM, or Groq).
   - Mint a unique `orb_...` API key.
2. **Grant Credits (`http://127.0.0.1:5174`):**
   - Open **Tenants** -> select your tenant -> **Manual Credit Adjust / Grant**.
   - Select **`+ Add Credits`**, enter `10` (`$10.00`), and confirm with a reason.
3. **Run Your Agent (`scripts/test_my_agent.py`):**
   ```powershell
   $env:ORBIT_API_KEY = "<paste_your_orb_key>"
   $env:ORBIT_BASE_URL = "http://127.0.0.1:8080/v1"
   uv run --directory sdk/python python ..\..\scripts\test_my_agent.py
   ```
   Observe `X-Orbit-Credits-Remaining-Nano-Usd` in the response headers and the durable task submission.
4. **Test Two-Way Credit Removal & `402` Hard Stop (`http://127.0.0.1:5174`):**
   - In the Tenant Detail Drawer, switch to **`- Deduct / Remove Credits`**.
   - Click **Zero Out Balance** (or enter an exact deduction) and confirm with an audit reason.
   - Re-run `scripts/test_my_agent.py` and verify ORBIT immediately blocks execution with `HTTP 402 TENANT_CREDITS_EXHAUSTED`.
