# ORBIT Enterprise VPC Order Form (Template)

This Order Form is entered into as of `<REPLACE_WITH_EFFECTIVE_DATE>` ("Effective Date") between **ORBIT** (`<REPLACE_WITH_LEGAL_ENTITY_NAME>`, `<REPLACE_WITH_LEGAL_ADDRESS>`) ("Licensor") and the Customer identified below ("Customer"), and incorporates by reference ORBIT's **End-User License Agreement (`/eula/`)** and **Data Processing Addendum (`/dpa/`)**.

---

## 1. Customer & Billing Details
| Field | Value |
| :--- | :--- |
| **Customer Legal Name** | `<REPLACE_WITH_CUSTOMER_LEGAL_NAME>` |
| **Registered Address** | `<REPLACE_WITH_CUSTOMER_ADDRESS>` |
| **Billing Contact (Name / Email)** | `<REPLACE_WITH_BILLING_NAME>` / `<REPLACE_WITH_BILLING_EMAIL>` |
| **Technical Contact (Name / Email)** | `<REPLACE_WITH_TECH_NAME>` / `<REPLACE_WITH_TECH_EMAIL>` |
| **Customer GSTIN / Tax ID (if applicable)** | `<REPLACE_WITH_GSTIN_OR_NA>` |
| **Deployment Binding ID (`ORBIT_DEPLOYMENT_ID`)** | `<REPLACE_WITH_ORG_DOMAIN_OR_CLUSTER_ID>` |

---

## 2. Licensed Software & Entitlements
| Parameter | Selection |
| :--- | :--- |
| **Product** | ORBIT Userspace Execution Kernel (`orbitd` Commercial Build, `v1.0.0`) |
| **License Tier** | `[ ] Startup` / `[ ] Enterprise` |
| **Term** | `[ ] 14-Day Pilot` / `[ ] 12-Month Annual` (Start: `<DATE>`, End: `<DATE>`) |
| **Renewal Grace Window** | `72 hours` (configurable in signed `orb_lic_v1` claims) |
| **Licensed `max_tenants`** | `<REPLACE_WITH_TENANT_CAP>` |
| **Licensed `max_concurrent_tasks`** | `<REPLACE_WITH_CONCURRENCY_CAP>` |
| **Enabled Commercial Features** | `postgres_rls`, `sso_oidc`, `oci_sandbox`, `audit_export` |

---

## 3. Fees & Tax Block
| Line Item | Amount (`INR` or `USD`) |
| :--- | :--- |
| **Subscription / Pilot Fee** | `<REPLACE_WITH_SUBSCRIPTION_FEE>` |
| **Tax (CGST+SGST / IGST @ 18% or 0% Export LUT)** | `<REPLACE_WITH_TAX_AMOUNT>` |
| **Total Payable** | `<REPLACE_WITH_TOTAL_AMOUNT>` |
| **Payment Terms** | Net 15 days from invoice date (or prepaid prior to license issuance) |

---

## 4. Offline License Delivery Terms (`orb_lic_v1`)
1. Upon execution (and payment for Annual terms), Licensor will issue a cryptographically signed **offline Ed25519 license key (`orb_lic_v1...`)** bound to the `ORBIT_DEPLOYMENT_ID` and entitlement limits above.
2. **Zero Phone-Home:** ORBIT Enterprise performs 100% offline signature and monotonic anti-rollback watermark verification (`0012_license_watermark.sql`); no telemetry, prompts, or usage data leave Customer's VPC.
3. **Key Rotation:** Licensor supports dual-key verification (`kid`) for zero-downtime key rotation.

---

## 5. Signatures
| For Customer | For ORBIT (Licensor) |
| :--- | :--- |
| Signature: ______________________ | Signature: ______________________ |
| Name / Title: `<REPLACE>` | Name / Title: `<REPLACE>` |
| Date: `<REPLACE>` | Date: `<REPLACE>` |
