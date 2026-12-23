# Razorpay & Dodo Payments Go-Live Checklist

Complete KYC, website verification, GST non-enrollment declaration, and Test-to-Live cutover guide for **ORBIT Cloud** (`₹2,000 / ₹8,000 / ₹40,000` INR via Razorpay and `$25 / $100 / $500` USD via Dodo Payments Merchant of Record).

---

## 1. Razorpay Individual / Sole-Proprietorship KYC
1. **Business Category:** Software / SaaS / Developer Infrastructure (`SAC 998315` — Hosting and IT Infrastructure Provisioning).
2. **Documents to Prepare (never commit to Git):**
   - Business/Founder bank account details & cancelled cheque / bank statement.
   - Business registration (Udyam Registration or Sole-Proprietorship proof, if applicable) and PAN/identity KYC submitted directly in Razorpay's encrypted portal.
3. **Website Verification Checklist (All Built & Live in `site/`):**
   - Home / Product Overview: `/`
   - Transparent Pricing & Prepaid Packs: `/pricing/`
   - Contact Us & Support Channels: `/contact/`
   - Terms of Service: `/terms/`
   - Privacy Policy (DPDP Act 2023): `/privacy/`
   - Refund & Cancellation Policy: `/refund-policy/`
   - Data Processing Addendum (DPA): `/dpa/`
   - Security & Trust Center: `/security/`
   - Enterprise End-User License Agreement: `/eula/`
   - Subprocessors: `/subprocessors/`
   - Grievance Officer (DPDP Rule 3): `/grievance/`
   - Public Status & Changelog: `/status/`, `/changelog/`

---

## 2. Printable GST Non-Enrollment Declaration (Turnover Below ₹20 Lakh)
> Use this template only if your aggregate annual turnover is below the GST registration threshold (₹20 lakh for services, or ₹10 lakh in special category states) and you are not making inter-state taxable supplies requiring mandatory registration. Consult a Chartered Accountant before crossing thresholds.

```text
DECLARATION OF NON-ENROLLMENT UNDER GST

Date: <REPLACE_WITH_DATE>
To: Razorpay Software Private Limited (Compliance & Onboarding Team)

Subject: Declaration for Non-Registration under Goods and Services Tax (GST)

I, <REPLACE_WITH_FOUNDER_LEGAL_NAME>, Proprietor / Authorized Signatory of
<REPLACE_WITH_BUSINESS_TRADE_NAME>, having principal place of business at
<REPLACE_WITH_BUSINESS_ADDRESS>, hereby declare that:

1. Our aggregate turnover in the current financial year is below the statutory
   threshold limit prescribed under Section 22 of the CGST Act, 2017 for
   mandatory GST registration (SAC 998315 — IT Infrastructure & Cloud Services).
2. Accordingly, we are not currently registered under the GST Act and do not
   possess a GSTIN.
3. We undertake to notify Razorpay promptly and furnish our GSTIN upon
   obtaining registration if our turnover crosses the statutory threshold or if
   registration otherwise becomes mandatory.

Signature: ___________________________
Name: <REPLACE_WITH_FOUNDER_LEGAL_NAME>
Trade Name: <REPLACE_WITH_BUSINESS_TRADE_NAME>
```

---

## 3. Razorpay Test-to-Live Cutover Checklist
1. Switch Razorpay Dashboard toggle from **Test Mode** to **Live Mode** after KYC approval.
2. Generate Live API Keys (`rzp_live_...`) and set via `wrangler secret put`:
   - `RAZORPAY_KEY_ID`
   - `RAZORPAY_KEY_SECRET`
3. Create a Live Webhook pointing to `https://app.<yourdomain>/api/cloud/webhooks/razorpay`:
   - Subscribe to `payment.captured` and `order.paid`.
   - Copy the Live Webhook Secret into `RAZORPAY_WEBHOOK_SECRET` via `wrangler secret put`.
4. Confirm Cloudflare WAF Custom Rule skips Bot Fight Mode on `/api/cloud/webhooks/razorpay` (see `deploy/cloudflare/CLOUDFLARE_SETUP.md`).
5. Run one live `₹2,000` (or minimum live pack) self-test purchase, confirm wallet credit (`NanoUsd`), sequential CGST Rule 46 invoice (`ORB/YY-YY/0001`), and Resend receipt email.

---

## 4. Dodo Payments (Merchant of Record — USD International)
1. Complete Dodo Payments merchant onboarding and domain verification (`https://app.<yourdomain>`).
2. Create 3 prepaid credit products (`$25 Starter`, `$100 Growth`, `$500 Scale`) and set their IDs in `cloud/` secrets:
   - `DODO_PRODUCT_STARTER_25`
   - `DODO_PRODUCT_GROWTH_100`
   - `DODO_PRODUCT_SCALE_500`
3. Set `DODO_ENVIRONMENT=live_mode`, `DODO_API_KEY`, and `DODO_WEBHOOK_SECRET` via `wrangler secret put`.
4. Configure Dodo webhook URL `https://app.<yourdomain>/api/cloud/webhooks/dodo` for `payment.succeeded` and confirm Cloudflare WAF skip rule is active.
