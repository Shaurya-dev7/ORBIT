export const COUNTRIES = [
  { code: "IN", label: "India (IN)" },
  { code: "US", label: "United States (US)" },
  { code: "GB", label: "United Kingdom (GB)" },
  { code: "SG", label: "Singapore (SG)" },
  { code: "DE", label: "Germany (DE)" },
  { code: "AE", label: "United Arab Emirates (AE)" },
  { code: "CA", label: "Canada (CA)" },
  { code: "AU", label: "Australia (AU)" },
  { code: "JP", label: "Japan (JP)" },
  { code: "OTHER", label: "Other" },
] as const;

export const INDIAN_STATES = [
  "Andhra Pradesh",
  "Arunachal Pradesh",
  "Assam",
  "Bihar",
  "Chhattisgarh",
  "Delhi",
  "Goa",
  "Gujarat",
  "Haryana",
  "Himachal Pradesh",
  "Jammu and Kashmir",
  "Jharkhand",
  "Karnataka",
  "Kerala",
  "Ladakh",
  "Madhya Pradesh",
  "Maharashtra",
  "Manipur",
  "Meghalaya",
  "Mizoram",
  "Nagaland",
  "Odisha",
  "Puducherry",
  "Punjab",
  "Rajasthan",
  "Sikkim",
  "Tamil Nadu",
  "Telangana",
  "Tripura",
  "Uttar Pradesh",
  "Uttarakhand",
  "West Bengal",
] as const;

export const ORG_ROLES = [
  { value: "founder", label: "Founder / CEO" },
  { value: "cto", label: "CTO / VP Engineering" },
  { value: "engineer", label: "AI / Backend Engineer" },
  { value: "devops", label: "DevOps / Security" },
  { value: "product", label: "Product / Ops" },
  { value: "other", label: "Other" },
] as const;

export const TEAM_SIZES = ["2-10", "11-50", "51-200", "200+"] as const;

export const COMPLIANCE_PRESETS = [
  { value: "standard", label: "Standard (Off)" },
  { value: "dpdp", label: "India DPDP" },
  { value: "gdpr", label: "EU GDPR" },
  { value: "hipaa", label: "US HIPAA" },
  { value: "ccpa", label: "US CCPA" },
] as const;

export const PERSONAL_EMAIL_DOMAINS = [
  "gmail.com",
  "yahoo.com",
  "outlook.com",
  "hotmail.com",
  "icloud.com",
  "proton.me",
  "protonmail.com",
];

export function slugifyWorkspace(input: string): string {
  return input
    .toLowerCase()
    .trim()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 48);
}
