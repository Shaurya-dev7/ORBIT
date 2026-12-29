export type PiiPresetId = "dpdp" | "gdpr" | "hipaa" | "all";
export type PiiModeId = "mask" | "refuse";

export interface CompliancePresetSpec {
  id: PiiPresetId;
  title: string;
  shortTitle: string;
  lawTitle: string;
  jurisdiction: string;
  bestFor: string;
  summary: string;
  whoNeedsIt: string;
  whatDetected: string[];
  exampleBefore: string;
  exampleAfter: string;
  keywords: string[];
}

export const COMPLIANCE_PRESETS: CompliancePresetSpec[] = [
  {
    id: "dpdp",
    title: "India DPDP",
    shortTitle: "DPDP",
    lawTitle: "Digital Personal Data Protection Act, 2023 & DPDP Rules, 2025",
    jurisdiction: "India",
    bestFor: "Apps & AI agents serving Indian residents or processing Indian personal data",
    summary: "Aadhaar, PAN, Indian mobile numbers, UPI/bank details, and personal identifiers.",
    whoNeedsIt:
      "Any app or AI agent serving users in India (or processing Indian residents' digital personal data from abroad). Operationalized via MeitY's DPDP Rules 2025, which mandate technical safeguards including masking, encryption, and tokenization (Rule 6) and strict breach-reporting timelines.",
    whatDetected: [
      "Aadhaar numbers (12-digit / Verhoeff patterns → [AADHAAR_REDACTED])",
      "PAN numbers (ABCDE1234F → [PAN_REDACTED])",
      "Indian mobile numbers (+91 → [PHONE_REDACTED])",
      "UPI / bank details, emails, and personal identifiers",
    ],
    exampleBefore: "Verify Aadhaar 4912 3847 5610 and PAN ABCDE1234F",
    exampleAfter: "Verify Aadhaar [AADHAAR_REDACTED] and PAN [PAN_REDACTED]",
    keywords: ["dpdp", "india", "aadhaar", "pan", "upi", "meity", "rule 6", "pii"],
  },
  {
    id: "gdpr",
    title: "EU GDPR",
    shortTitle: "GDPR",
    lawTitle: "General Data Protection Regulation (EU & UK)",
    jurisdiction: "EU / UK",
    bestFor: "Teams handling personal data of EU or UK residents under privacy-by-design",
    summary: "EU/UK emails, IBANs, payment cards, national IDs, passports, and IP addresses.",
    whoNeedsIt:
      "Any organization handling personally identifiable information (PII) of EU or UK residents, enforcing data minimization (privacy by design), explicit consent, and preventing unauthorized third-party LLM transfers.",
    whatDetected: [
      "EU/UK email addresses ([EMAIL_REDACTED])",
      "IBANs & payment cards ([IBAN_REDACTED], [CARD_REDACTED])",
      "National IDs & passport numbers",
      "IP addresses ([IP_REDACTED]), phone numbers, and contact identifiers",
    ],
    exampleBefore: "Refund IBAN DE89370400440532013000 for maria@example.de",
    exampleAfter: "Refund IBAN [IBAN_REDACTED] for [EMAIL_REDACTED]",
    keywords: ["gdpr", "eu", "uk", "iban", "passport", "email", "ip", "privacy", "pii"],
  },
  {
    id: "hipaa",
    title: "US HIPAA",
    shortTitle: "HIPAA",
    lawTitle: "Health Insurance Portability and Accountability Act",
    jurisdiction: "United States",
    bestFor: "Clinical, triage, and medical billing AI agents touching Protected Health Information",
    summary: "SSNs, Medical Record Numbers (MRNs), patient identifiers, and clinical dates.",
    whoNeedsIt:
      "US healthcare providers, health plans, clearinghouses, and business associates building clinical, triage, or medical billing AI agents handling Protected Health Information (PHI).",
    whatDetected: [
      "Social Security Numbers ([SSN_REDACTED])",
      "Medical Record Numbers ([MRN_REDACTED])",
      "Patient names, dates of birth, and dates tied to care",
      "Health plan beneficiary numbers and clinical contact identifiers",
    ],
    exampleBefore: "Patient SSN 123-45-6789, MRN-884120 admitted 04/12",
    exampleAfter: "Patient SSN [SSN_REDACTED], [MRN_REDACTED] admitted [DATE_REDACTED]",
    keywords: ["hipaa", "us", "healthcare", "phi", "ssn", "mrn", "medical", "pii"],
  },
  {
    id: "all",
    title: "Strict All",
    shortTitle: "Strict All",
    lawTitle: "Multi-Region Compliance + Credential Leak Shield",
    jurisdiction: "Global (IN · EU · US)",
    bestFor: "Global B2B/enterprise teams and coding/support agents touching repos or tickets",
    summary: "Combines DPDP, GDPR, and HIPAA detectors plus API keys, JWTs, and private keys.",
    whoNeedsIt:
      "Global B2B/enterprise teams operating across India, EU, and US, or coding/support agents touching repositories and internal tickets.",
    whatDetected: [
      "Every India DPDP, EU GDPR, and US HIPAA detector combined",
      "API keys & cloud tokens (AWS, GCP, GitHub, LLM keys → [SECRET_REDACTED])",
      "JWTs, private keys, and payment card numbers",
    ],
    exampleBefore: "Use sk-live-98a7... for customer PAN ABCDE1234F",
    exampleAfter: "Use [SECRET_REDACTED] for customer PAN [PAN_REDACTED]",
    keywords: ["strict", "all", "secret", "token", "jwt", "aws", "github", "api key", "dpdp", "gdpr", "hipaa", "pii"],
  },
];

export const COMPLIANCE_PRESET_MAP: Record<PiiPresetId, CompliancePresetSpec> = {
  dpdp: COMPLIANCE_PRESETS[0],
  gdpr: COMPLIANCE_PRESETS[1],
  hipaa: COMPLIANCE_PRESETS[2],
  all: COMPLIANCE_PRESETS[3],
};

export function normalizePiiPreset(v?: string | null): PiiPresetId {
  const s = (v ?? "").trim().toLowerCase();
  if (s === "gdpr" || s === "hipaa" || s === "all" || s === "dpdp") return s;
  return "dpdp";
}

export function normalizePiiMode(v?: string | null): PiiModeId {
  const s = (v ?? "").trim().toLowerCase();
  return s === "refuse" || s === "block" ? "refuse" : "mask";
}

export const COMPLIANCE_EXPLAINERS = {
  maskVsBlock: {
    mask: "Mask (Recommended) replaces detected identifiers with deterministic placeholders in-flight before the prompt leaves ORBIT, and restores authorized tokens safely on exit without leaking raw PII to upstream LLM providers.",
    block:
      "Block fails closed immediately (HTTP 422 / policy block) before any upstream provider call is made whenever protected identifiers are detected.",
  },
  streamingSse:
    "ORBIT scans streamed Server-Sent Events (SSE) using a sliding cross-chunk buffer so identifiers split across token boundaries (for example, half an Aadhaar or card number in two consecutive deltas) are still caught and masked or blocked before reaching the client.",
  loopHealing:
    "ORBIT's 4-tier loop self-healing watches for repeated identical tool/LLM bursts, injects a corrective nudge on oscillating agents, fails over to backup provider keys when upstream calls degrade, and pauses runaway spirals before credits burn.",
  disclaimer:
    "ORBIT enforces technical PII detection, masking, and fail-closed safeguards. Consult qualified legal counsel to satisfy full organizational regulatory compliance obligations.",
} as const;
