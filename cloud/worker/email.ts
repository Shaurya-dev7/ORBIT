import { CloudEnv } from "./types";

export interface EmailSendResult {
  sent: boolean;
  skipped?: string;
  id?: string;
}

export function escapeHtml(raw: string): string {
  return raw
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function portalUrl(env: CloudEnv): string {
  return (env.CLOUD_PUBLIC_URL ?? "https://cloud.orbitkernel.dev").replace(/\/+$/, "");
}

function wrapHtml(title: string, bodyHtml: string): string {
  return `<!doctype html><html><body style="font-family:Inter,system-ui,sans-serif;background:#08090C;color:#F5F6F8;padding:24px;margin:0;"><div style="max-width:560px;margin:0 auto;background:#0C0E13;border:1px solid #1F232D;border-radius:10px;padding:24px;"><div style="font-size:12px;letter-spacing:1.2px;color:#FF5A1F;font-weight:700;text-transform:uppercase;">ORBIT CLOUD</div><h1 style="font-size:20px;margin:8px 0 16px;">${escapeHtml(title)}</h1><div style="font-size:14px;line-height:1.6;color:#B0B8C9;">${bodyHtml}</div><hr style="border:none;border-top:1px solid #1F232D;margin:20px 0;"/><div style="font-size:12px;color:#6B7280;">ORBIT Systems &middot; Bhubaneswar, Odisha 751001, India &middot; Grievance Officer: grievance@orbitkernel.dev</div></div></body></html>`;
}

export async function sendResendEmail(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: {
    to: string;
    subject: string;
    title: string;
    bodyHtml: string;
    text: string;
    idempotencyKey: string;
  },
): Promise<EmailSendResult> {
  if (!env.RESEND_API_KEY || !params.to.trim()) {
    return { sent: false, skipped: "RESEND_NOT_CONFIGURED" };
  }
  const baseUrl = (env.RESEND_API_BASE_URL ?? "https://api.resend.com").replace(/\/+$/, "");
  const from = env.EMAIL_FROM ?? "ORBIT Cloud <noreply@orbitkernel.dev>";
  try {
    const resp = await fetchFn(`${baseUrl}/emails`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${env.RESEND_API_KEY}`,
        "content-type": "application/json",
        "idempotency-key": params.idempotencyKey,
      },
      body: JSON.stringify({
        from,
        to: [params.to.trim()],
        subject: params.subject,
        html: wrapHtml(params.title, params.bodyHtml),
        text: params.text,
      }),
    });
    if (!resp.ok) {
      return { sent: false, skipped: `HTTP_${resp.status}` };
    }
    const data = (await resp.json().catch(() => ({}))) as { id?: string };
    return { sent: true, id: data.id };
  } catch {
    return { sent: false, skipped: "NETWORK_ERROR" };
  }
}

export async function sendWelcomeEmail(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: { to: string; tenantId: string; workspaceName: string; accountType: string },
): Promise<EmailSendResult> {
  const ws = escapeHtml(params.workspaceName);
  const tid = escapeHtml(params.tenantId);
  const url = portalUrl(env);
  return sendResendEmail(env, fetchFn, {
    to: params.to,
    subject: `Welcome to ORBIT Cloud — ${params.workspaceName}`,
    title: "Your governed execution workspace is ready",
    bodyHtml: `<p>Workspace <strong>${ws}</strong> (<span style="font-family:monospace;">${tid}</span>, ${escapeHtml(params.accountType)}) is active with zero-overshoot prepaid metering and mandatory BYOK isolation.</p><p>Next steps: connect your encrypted BYOK key and mint a scoped API key at <a href="${escapeHtml(url)}" style="color:#FF5A1F;">${escapeHtml(url)}</a>.</p>`,
    text: `Welcome to ORBIT Cloud! Workspace ${params.workspaceName} (${params.tenantId}, ${params.accountType}) is active. Visit ${url} to connect your BYOK key.`,
    idempotencyKey: `welcome:${params.tenantId}`,
  });
}

export async function sendPaymentReceiptEmail(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: {
    to: string;
    invoiceNumber: string;
    externalRef: string;
    amountDisplay: string;
    creditedUsdDisplay: string;
    sacCode: string;
  },
): Promise<EmailSendResult> {
  const url = portalUrl(env);
  return sendResendEmail(env, fetchFn, {
    to: params.to,
    subject: `ORBIT Receipt ${params.invoiceNumber} — ${params.amountDisplay}`,
    title: `Payment Confirmed (${params.invoiceNumber})`,
    bodyHtml: `<p>We have received <strong>${escapeHtml(params.amountDisplay)}</strong> and credited <strong>${escapeHtml(params.creditedUsdDisplay)}</strong> to your ORBIT Cloud wallet.</p><p>Invoice: <strong>${escapeHtml(params.invoiceNumber)}</strong> &middot; SAC: ${escapeHtml(params.sacCode)} &middot; Ref: ${escapeHtml(params.externalRef)}</p><p>View or print your CGST Rule 46 document in the <a href="${escapeHtml(url)}" style="color:#FF5A1F;">Cloud Portal</a>.</p>`,
    text: `Payment confirmed (${params.invoiceNumber}). Paid ${params.amountDisplay}, credited ${params.creditedUsdDisplay}. SAC ${params.sacCode}. View at ${url}.`,
    idempotencyKey: `receipt:${params.externalRef}`,
  });
}

export async function sendLowBalanceEmail(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: {
    to: string;
    tenantId: string;
    workspaceName?: string | null;
    alertKind: "low_balance_warning" | "balance_exhausted" | string;
    balanceUsdDisplay: string;
  },
): Promise<EmailSendResult> {
  const isExhausted = params.alertKind === "balance_exhausted";
  const url = portalUrl(env);
  const hourBucket = new Date().toISOString().slice(0, 13);
  const ws = escapeHtml(params.workspaceName ?? params.tenantId);
  return sendResendEmail(env, fetchFn, {
    to: params.to,
    subject: isExhausted
      ? `ORBIT Cloud: Credits Exhausted ($0.00 Hard Stop) — ${params.workspaceName ?? params.tenantId}`
      : `ORBIT Cloud: Low Credit Balance (${params.balanceUsdDisplay})`,
    title: isExhausted ? "Prepaid Credits Exhausted" : "Low Prepaid Credit Balance",
    bodyHtml: isExhausted
      ? `<p>Workspace <strong>${ws}</strong> has reached <strong>${escapeHtml(params.balanceUsdDisplay)}</strong>. ORBIT has enforced the deterministic <code>$0.00</code> hard stop (<code>402 TENANT_CREDITS_EXHAUSTED</code>) so no surprise charges accrue.</p><p>Top up at <a href="${escapeHtml(url)}" style="color:#FF5A1F;">${escapeHtml(url)}</a> to resume execution.</p>`
      : `<p>Workspace <strong>${ws}</strong> currently has <strong>${escapeHtml(params.balanceUsdDisplay)}</strong> remaining. Top up before reaching <code>$0.00</code> to avoid dispatch pauses: <a href="${escapeHtml(url)}" style="color:#FF5A1F;">${escapeHtml(url)}</a>.</p>`,
    text: isExhausted
      ? `Workspace ${params.workspaceName ?? params.tenantId} reached ${params.balanceUsdDisplay} ($0.00 hard stop). Top up at ${url}.`
      : `Workspace ${params.workspaceName ?? params.tenantId} balance is ${params.balanceUsdDisplay}. Top up at ${url}.`,
    idempotencyKey: `balance:${params.tenantId}:${params.alertKind}:${hourBucket}`,
  });
}

export async function sendSecurityAlertEmail(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: {
    to: string;
    tenantId: string;
    eventKind: "api_key_created" | "api_key_revoked" | "byok_saved" | "byok_deleted";
    detail: string;
    idempotencySuffix: string;
  },
): Promise<EmailSendResult> {
  return sendResendEmail(env, fetchFn, {
    to: params.to,
    subject: `ORBIT Security Alert: ${params.eventKind.replaceAll("_", " ")}`,
    title: "Workspace Security Event",
    bodyHtml: `<p>Security action <strong>${escapeHtml(params.eventKind)}</strong> occurred on tenant <span style="font-family:monospace;">${escapeHtml(params.tenantId)}</span>: ${escapeHtml(params.detail)}.</p><p>For your security, raw API keys and BYOK secrets are never included in emails.</p>`,
    text: `Security action ${params.eventKind} on tenant ${params.tenantId}: ${params.detail}. Raw secrets are never included in emails.`,
    idempotencyKey: `sec:${params.tenantId}:${params.eventKind}:${params.idempotencySuffix}`,
  });
}

export async function sendPrivacyActionEmail(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: {
    to: string;
    tenantId: string;
    action: "consent_withdrawn" | "workspace_deletion_scheduled";
    effectiveAt: string;
    scheduledPurgeAt?: string;
  },
): Promise<EmailSendResult> {
  const isDeletion = params.action === "workspace_deletion_scheduled";
  return sendResendEmail(env, fetchFn, {
    to: params.to,
    subject: isDeletion
      ? "ORBIT Cloud: Workspace Deletion Scheduled (30-Day Purge)"
      : "ORBIT Cloud: DPDP Consent Withdrawn",
    title: isDeletion ? "Workspace Deletion Scheduled" : "DPDP Consent Withdrawn",
    bodyHtml: isDeletion
      ? `<p>Workspace <span style="font-family:monospace;">${escapeHtml(params.tenantId)}</span> deletion was requested at ${escapeHtml(params.effectiveAt)}. All BYOK keys have been shredded, active tasks cancelled, and API keys revoked. Scheduled purge: <strong>${escapeHtml(params.scheduledPurgeAt ?? "30 days")}</strong>. Statutory tax invoices remain retained for 8 years.</p>`
      : `<p>DPDP consent was withdrawn for <span style="font-family:monospace;">${escapeHtml(params.tenantId)}</span> at ${escapeHtml(params.effectiveAt)}. Execution is suspended and active API keys are revoked. You retain read-only export access.</p>`,
    text: isDeletion
      ? `Workspace ${params.tenantId} deletion requested at ${params.effectiveAt}. BYOK shredded, scheduled purge: ${params.scheduledPurgeAt ?? "30 days"}.`
      : `DPDP consent withdrawn for ${params.tenantId} at ${params.effectiveAt}. Execution suspended and API keys revoked.`,
    idempotencyKey: `privacy:${params.tenantId}:${params.action}:${params.effectiveAt}`,
  });
}

export async function sendFounderLeadAlertEmail(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: { companyName: string; contactName: string; email: string; deploymentModel: string; leadId: string },
): Promise<EmailSendResult> {
  if (!env.FOUNDER_ALERT_EMAIL) {
    return { sent: false, skipped: "FOUNDER_ALERT_EMAIL_UNSET" };
  }
  return sendResendEmail(env, fetchFn, {
    to: env.FOUNDER_ALERT_EMAIL,
    subject: `New ORBIT Enterprise Lead: ${params.companyName}`,
    title: "New Enterprise VPC Pilot Inquiry",
    bodyHtml: `<p><strong>Company:</strong> ${escapeHtml(params.companyName)}<br/><strong>Contact:</strong> ${escapeHtml(params.contactName)} (${escapeHtml(params.email)})<br/><strong>Deployment:</strong> ${escapeHtml(params.deploymentModel)}<br/><strong>Lead ID:</strong> ${escapeHtml(params.leadId)}</p>`,
    text: `New Enterprise Lead: ${params.companyName} | ${params.contactName} (${params.email}) | ${params.deploymentModel} | Lead ID: ${params.leadId}`,
    idempotencyKey: `lead:${params.leadId}`,
  });
}

export async function sendTeamInviteEmail(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: {
    to: string;
    tenantId: string;
    invitedByEmail: string;
    role: string;
    inviteUrl: string;
    inviteId: string;
  },
): Promise<EmailSendResult> {
  return sendResendEmail(env, fetchFn, {
    to: params.to,
    subject: `You are invited to an ORBIT Cloud workspace (${params.role})`,
    title: "ORBIT Cloud Workspace Invitation",
    bodyHtml: `<p><strong>${escapeHtml(params.invitedByEmail)}</strong> invited you to join workspace <span style="font-family:monospace;">${escapeHtml(params.tenantId)}</span> with role <strong>${escapeHtml(params.role)}</strong>.</p><p><a href="${escapeHtml(params.inviteUrl)}" style="color:#FF5A1F;">Accept Workspace Invite</a></p>`,
    text: `${params.invitedByEmail} invited you to ORBIT Cloud workspace ${params.tenantId} as ${params.role}. Accept at: ${params.inviteUrl}`,
    idempotencyKey: `invite:${params.inviteId}`,
  });
}
