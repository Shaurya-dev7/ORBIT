// Pure validation, payload serialization (matching PublicEnterpriseLeadRequest),
// formatted brief builder, and bounded mailto: builder for /contact/.

export type DeploymentModel = "vpc_self_hosted" | "dedicated_cloud" | "hybrid";

export interface PilotFormInput {
  companyName: string;
  contactName: string;
  email: string;
  deploymentModel: DeploymentModel;
  estimatedAgents?: number | string | null;
  compliancePreset: string;
  notes?: string;
  website?: string;
}

export interface PilotValidationResult {
  ok: boolean;
  errors: Record<string, string>;
}

export interface EnterpriseLeadPayload {
  company_name: string;
  contact_name: string;
  email: string;
  deployment_model: DeploymentModel;
  estimated_agents?: number;
  compliance_needs: string[];
  notes?: string;
  website?: string;
}

const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/;

export function normalizeDeploymentModel(raw: string): DeploymentModel {
  if (raw === "dedicated_cloud" || raw === "hybrid" || raw === "vpc_self_hosted") {
    return raw;
  }
  if (raw.toLowerCase().includes("managed") || raw.toLowerCase().includes("cloud")) {
    return "dedicated_cloud";
  }
  if (raw.toLowerCase().includes("hybrid")) {
    return "hybrid";
  }
  return "vpc_self_hosted";
}

export function validatePilotForm(input: PilotFormInput): PilotValidationResult {
  const errors: Record<string, string> = {};
  if (!input.companyName.trim()) {
    errors.companyName = "Company or organization name is required.";
  }
  if (!input.contactName.trim()) {
    errors.contactName = "Your name is required.";
  }
  const email = input.email.trim();
  if (!email) {
    errors.email = "Work email is required.";
  } else if (!EMAIL_RE.test(email)) {
    errors.email = "Enter a valid work email address.";
  }
  if (
    input.estimatedAgents !== undefined &&
    input.estimatedAgents !== null &&
    String(input.estimatedAgents).trim() !== ""
  ) {
    const n = Number(input.estimatedAgents);
    if (!Number.isFinite(n) || n < 1 || !Number.isInteger(n)) {
      errors.estimatedAgents = "Estimated agents must be a positive whole number.";
    }
  }
  return {
    ok: Object.keys(errors).length === 0,
    errors,
  };
}

export function buildEnterpriseLeadPayload(
  input: PilotFormInput,
): EnterpriseLeadPayload {
  const agentsRaw =
    input.estimatedAgents !== undefined &&
    input.estimatedAgents !== null &&
    String(input.estimatedAgents).trim() !== ""
      ? Math.floor(Number(input.estimatedAgents))
      : undefined;

  const payload: EnterpriseLeadPayload = {
    company_name: input.companyName.trim(),
    contact_name: input.contactName.trim(),
    email: input.email.trim(),
    deployment_model: normalizeDeploymentModel(input.deploymentModel),
    compliance_needs: input.compliancePreset.trim()
      ? [input.compliancePreset.trim()]
      : [],
  };

  if (agentsRaw !== undefined && Number.isFinite(agentsRaw) && agentsRaw > 0) {
    payload.estimated_agents = agentsRaw;
  }
  const notes = input.notes?.trim();
  if (notes) payload.notes = notes;
  const website = input.website?.trim();
  if (website) payload.website = website;

  return payload;
}

export function buildPilotBrief(input: PilotFormInput): string {
  const agents =
    input.estimatedAgents !== undefined &&
    input.estimatedAgents !== null &&
    String(input.estimatedAgents).trim() !== ""
      ? String(input.estimatedAgents).trim()
      : "Unspecified";

  return [
    `Company: ${input.companyName.trim() || "Unspecified"}`,
    `Contact: ${input.contactName.trim() || "Unspecified"}`,
    `Work Email: ${input.email.trim() || "Unspecified"}`,
    `Deployment Model: ${normalizeDeploymentModel(input.deploymentModel)}`,
    `Estimated Concurrent Agents: ${agents}`,
    `Compliance Preset: ${input.compliancePreset.trim() || "India DPDP"}`,
    `Workload Notes: ${input.notes?.trim() || "N/A"}`,
  ].join("\n");
}

export function buildPilotMailto(
  targetEmail: string,
  input: PilotFormInput,
): string {
  const company = input.companyName.trim() || "Customer";
  const subject = encodeURIComponent(`Orbit 14-Day Pilot Request — ${company}`);
  const brief = buildPilotBrief(input);
  const maxBodyLen = 1400;
  const bounded =
    brief.length > maxBodyLen ? `${brief.slice(0, maxBodyLen - 3)}...` : brief;
  const body = encodeURIComponent(bounded);
  return `mailto:${targetEmail}?subject=${subject}&body=${body}`;
}
