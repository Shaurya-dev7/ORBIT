import { useState } from "react";
import { motion } from "motion/react";
import { CheckCheck } from "lucide-react";
import CountUp from "./reactbits/CountUp";
import "./OrbitPricingTiers.css";

interface OrbitPricingTiersProps {
  cloudBaseUrl: string;
  contactHref?: string;
}

const PLANS = [
  {
    name: "Developer Starter",
    description:
      "Prepaid BYOK credits for solo builders and pilot workflows with zero monthly lock-in.",
    usd: 25,
    inr: 2000,
    unitLabel: "prepaid pack",
    popular: false,
    ctaText: "Buy Starter Pack",
    hrefSuffix: "/?intent=credits&pack=25",
    includesTitle: "Included with BYOK:",
    includes: [
      "Up to 50,000 gateway calls equivalent",
      "SQLite WAL / Postgres durable checkpoints",
      "Epoch fencing & OUTCOME_UNKNOWN safety",
      "Zero charge for idle agents",
    ],
  },
  {
    name: "Production Fleet",
    description:
      "Best value for live multi-agent fleets needing strict budgets, PII shielding, and sandboxes.",
    usd: 100,
    inr: 8000,
    unitLabel: "prepaid pack",
    popular: true,
    ctaText: "Start Production Pack",
    hrefSuffix: "/?intent=credits&pack=100",
    includesTitle: "Everything in Starter, plus:",
    includes: [
      "Atomic NanoUsd budget shield ($0.00 overshoot)",
      "Streaming PII redaction (DPDP / GDPR / HIPAA)",
      "24-provider failover & TTFT cache affinity",
      "Wasmtime & OCI sandbox execution",
    ],
  },
  {
    name: "Scale & VPC",
    description:
      "High-volume $500 Cloud pack or offline Ed25519 self-hosted license inside your own VPC.",
    usd: 500,
    inr: 40000,
    unitLabel: "pack or VPC quote",
    popular: false,
    ctaText: "Request VPC Pilot",
    hrefSuffix: "/contact/",
    isContact: true,
    includesTitle: "Everything in Production, plus:",
    includes: [
      "Offline Ed25519 timed license (orb_lic_v1...)",
      "Zero phone-home telemetry in private VPC",
      "CGST Rule 46 / Dodo MoR tax invoicing",
      "14-day pilot key & <24h engineering SLA",
    ],
  },
];

export default function OrbitPricingTiers({
  cloudBaseUrl,
  contactHref = "/contact/",
}: OrbitPricingTiersProps) {
  const [isInr, setIsInr] = useState(false);
  const [hasToggled, setHasToggled] = useState(false);
  const base = cloudBaseUrl.replace(/\/+$/, "");

  return (
    <div className="opt-wrap">
      <div className="opt-header">
        <div>
          <h1 className="opt-heading">Plans &amp; Prepaid Packs</h1>
          <p className="opt-sub">
            Bring your own LLM keys via AES-256-GCM BYOK. Pay only for governed execution—never idle seats.
          </p>
        </div>

        <div className="opt-switch" role="group" aria-label="Select display currency">
          <button
            id="opt-currency-usd"
            type="button"
            className={`opt-switch-btn ${!isInr ? "is-active" : ""}`}
            aria-pressed={!isInr}
            onClick={() => {
              setHasToggled(true);
              setIsInr(false);
            }}
          >
            {!isInr && (
              <motion.span
                layoutId="orbit-currency-switch"
                className="opt-switch-pill"
                transition={{ type: "spring", stiffness: 500, damping: 32 }}
              />
            )}
            <span>USD ($)</span>
          </button>

          <button
            id="opt-currency-inr"
            type="button"
            className={`opt-switch-btn ${isInr ? "is-active" : ""}`}
            aria-pressed={isInr}
            onClick={() => {
              setHasToggled(true);
              setIsInr(true);
            }}
          >
            {isInr && (
              <motion.span
                layoutId="orbit-currency-switch"
                className="opt-switch-pill"
                transition={{ type: "spring", stiffness: 500, damping: 32 }}
              />
            )}
            <span>
              INR (&#8377;)
              <span className="opt-switch-badge" style={{ marginLeft: "0.4rem" }}>
                UPI · GST
              </span>
            </span>
          </button>
        </div>
      </div>

      <div className="opt-grid-shell">
        {PLANS.map((plan, idx) => (
          <motion.article
            key={plan.name}
            initial={{ opacity: 0.9, y: 10 }}
            whileInView={{ opacity: 1, y: 0 }}
            viewport={{ once: true, amount: 0.2 }}
            transition={{ duration: 0.4, delay: idx * 0.08 }}
            className={`opt-card ${plan.popular ? "opt-card--popular" : ""}`}
          >
            <div>
              {plan.popular && <span className="opt-popular-pill">Popular</span>}

              <div className="opt-price-row">
                <span className="opt-price-val mono">
                  {hasToggled ? (
                    <CountUp
                      from={isInr ? plan.usd : plan.inr}
                      to={isInr ? plan.inr : plan.usd}
                      prefix={isInr ? "₹" : "$"}
                      duration={0.55}
                      mode="count"
                    />
                  ) : (
                    `$${plan.usd}`
                  )}
                </span>
                <span className="opt-price-unit">/ {plan.unitLabel}</span>
              </div>

              <h2 className="opt-name">{plan.name}</h2>
              <p className="opt-desc">{plan.description}</p>

              <div className="opt-includes">
                <h3 className="opt-includes-title">{plan.includesTitle}</h3>
                <ul className="opt-list">
                  {plan.includes.map((item) => (
                    <li key={item} className="opt-list-item">
                      <span className="opt-check-circle" aria-hidden="true">
                        <CheckCheck size={13} strokeWidth={2.3} />
                      </span>
                      <span>{item}</span>
                    </li>
                  ))}
                </ul>
              </div>
            </div>

            <a
              href={plan.isContact ? contactHref : `${base}${plan.hrefSuffix}`}
              className="opt-cta"
            >
              {plan.ctaText}
            </a>
          </motion.article>
        ))}
      </div>
    </div>
  );
}
