import assert from "node:assert/strict";
import {
  calculateOrbitPricing,
  clampNonNegative,
  INR_PER_USD,
} from "../src/lib/pricing-calc.ts";
import {
  buildEnterpriseLeadPayload,
  buildPilotBrief,
  buildPilotMailto,
  normalizeDeploymentModel,
  validatePilotForm,
} from "../src/lib/contact-form.ts";

// 1. Pricing Calculator Tests
{
  assert.equal(INR_PER_USD, 92.83, "FX rate must match orbit-core 92.83");

  const zero = calculateOrbitPricing({
    gatewayCalls: 0,
    durableSteps: 0,
    securityChecks: 0,
    sandboxRuns: 0,
    storageGbMonths: 0,
  });
  assert.equal(zero.totalUsd, 0);
  assert.equal(zero.totalInr, 0);
  assert.match(zero.recommendedUsdPack, /\$25 Starter/);
  assert.match(zero.recommendedInrPack, /₹2,000 Starter/);

  const typical = calculateOrbitPricing({
    gatewayCalls: 100_000,
    durableSteps: 25_000,
    securityChecks: 20_000,
    sandboxRuns: 500,
    storageGbMonths: 5,
  });
  // 50 + 37.5 + 50 + 0.625 + 0.75 = 138.875
  assert.equal(typical.gatewayUsd, 50);
  assert.equal(typical.stepsUsd, 37.5);
  assert.equal(typical.securityUsd, 50);
  assert.equal(typical.sandboxUsd, 0.625);
  assert.equal(typical.storageUsd, 0.75);
  assert.equal(Number(typical.totalUsd.toFixed(2)), 138.88);
  assert.equal(typical.totalInr, Math.round(138.875 * 92.83));
  assert.equal(typical.recommendedUsdPack, "$500 Scale Pack");
  assert.equal(typical.recommendedInrPack, "₹40,000 Scale Pack");

  const starter = calculateOrbitPricing({
    gatewayCalls: 10_000,
    durableSteps: 5_000,
    securityChecks: 0,
    sandboxRuns: 0,
    storageGbMonths: 0,
  });
  assert.equal(starter.totalUsd, 12.5);
  assert.equal(starter.recommendedUsdPack, "$25 Starter Pack");
  assert.equal(starter.recommendedInrPack, "₹2,000 Starter Pack");

  const enterprise = calculateOrbitPricing({
    gatewayCalls: 2_000_000,
    durableSteps: 500_000,
    securityChecks: 0,
    sandboxRuns: 0,
    storageGbMonths: 0,
  });
  assert.equal(enterprise.totalUsd, 1750);
  assert.match(enterprise.recommendedUsdPack, /Enterprise Custom/);
  assert.match(enterprise.recommendedInrPack, /Enterprise Custom/);

  // Negative / NaN / Infinity sanitization
  assert.equal(clampNonNegative(-100), 0);
  assert.equal(clampNonNegative(Number.NaN), 0);
  assert.equal(clampNonNegative(Number.POSITIVE_INFINITY), 0);
  assert.equal(clampNonNegative("not-a-number"), 0);
}

// 2. Contact Form & Enterprise Lead Contract Tests
{
  const invalid = validatePilotForm({
    companyName: "",
    contactName: "",
    email: "bad-email",
    deploymentModel: "vpc_self_hosted",
    estimatedAgents: -5,
    compliancePreset: "India DPDP",
  });
  assert.equal(invalid.ok, false);
  assert.ok(invalid.errors.companyName);
  assert.ok(invalid.errors.contactName);
  assert.ok(invalid.errors.email);
  assert.ok(invalid.errors.estimatedAgents);

  assert.equal(normalizeDeploymentModel("Managed Cloud"), "dedicated_cloud");
  assert.equal(normalizeDeploymentModel("hybrid"), "hybrid");
  assert.equal(normalizeDeploymentModel("other"), "vpc_self_hosted");

  const validInput = {
    companyName: "Acme FinTech",
    contactName: "Jane Doe",
    email: "cto@acme.test",
    deploymentModel: "hybrid",
    estimatedAgents: "250",
    compliancePreset: "India DPDP",
    notes: "500 RPM peak",
  };
  const okRes = validatePilotForm(validInput);
  assert.equal(okRes.ok, true);

  const payload = buildEnterpriseLeadPayload(validInput);
  assert.deepEqual(payload, {
    company_name: "Acme FinTech",
    contact_name: "Jane Doe",
    email: "cto@acme.test",
    deployment_model: "hybrid",
    estimated_agents: 250,
    compliance_needs: ["India DPDP"],
    notes: "500 RPM peak",
  });

  const brief = buildPilotBrief(validInput);
  assert.match(brief, /Company: Acme FinTech/);
  assert.match(brief, /Deployment Model: hybrid/);
  assert.match(brief, /Estimated Concurrent Agents: 250/);

  const mailto = buildPilotMailto("support@orbit-os.example.com", validInput);
  assert.ok(mailto.startsWith("mailto:support@orbit-os.example.com?subject="));
  assert.ok(mailto.includes("Acme%20FinTech"));
  assert.ok(mailto.includes("cto%40acme.test"));
}

console.log("ALL ALGORITHM UNIT TESTS PASSED (pricing-calc.ts + contact-form.ts).");
