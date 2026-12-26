export interface PlainEnglishTranslation {
  code: string;
  title: string;
  summary: string;
  action: string;
}

const ERROR_CATALOG: Record<string, Omit<PlainEnglishTranslation, "code">> = {
  OUTCOME_UNKNOWN: {
    title: "Action paused for your confirmation",
    summary:
      "Your agent disconnected while running an external action. ORBIT paused it instead of blindly retrying so you never get double-charged.",
    action: "Review the pending action in Approvals and confirm whether to resume or cancel.",
  },
  PROJECT_BUDGET_EXHAUSTED: {
    title: "Project daily spend limit reached",
    summary:
      "This project hit its daily spending cap, so ORBIT blocked the request before any extra cost was incurred.",
    action: "Raise the project's daily cap in Project Settings or wait until 00:00 UTC reset.",
  },
  TENANT_CREDITS_EXHAUSTED: {
    title: "Prepaid wallet balance is $0.00",
    summary:
      "Your workspace credit balance is exhausted and ORBIT enforced the hard stop with zero overshoot.",
    action: "Top up credits in Credits & Billing to resume agent execution.",
  },
  VELOCITY_WATCHDOG_TRIPPED: {
    title: "Runaway agent loop stopped",
    summary:
      "ORBIT detected repeated identical calls and stopped the loop automatically to protect your budget.",
    action: "Inspect the task trace or adjust your prompt before retrying.",
  },
  ALL_PROVIDERS_EXHAUSTED: {
    title: "All active AI provider keys failed",
    summary:
      "ORBIT tried every enabled key in your failover order, and all upstream providers returned errors or rate limits.",
    action: "Check provider status, enable another key, or add a backup key via + Add Key.",
  },
  PROJECT_SCOPE_MISMATCH: {
    title: "API key is locked to another project",
    summary:
      "This orb_... key is pinned to a specific project and cannot be used to call a different project.",
    action: "Use the matching project's orb_... key or create a workspace-wide key.",
  },
  PROVIDER_KEY_NAME_CONFLICT: {
    title: "Key name already exists",
    summary:
      "Another AI provider key in your workspace already uses that display name.",
    action: "Choose a unique name such as 'OpenAI Backup' or 'Claude Production'.",
  },
};

export function translateKernelError(
  code: string,
  fallbackMessage?: string,
): PlainEnglishTranslation {
  const normalized = code.trim().toUpperCase();
  const entry = ERROR_CATALOG[normalized];
  if (entry) {
    return { code: normalized, ...entry };
  }
  return {
    code: normalized || "UNKNOWN_ERROR",
    title: "Request could not be completed",
    summary: fallbackMessage || "ORBIT blocked or failed to complete the operation.",
    action: "Check the raw error code in Advanced Settings or review your workspace configuration.",
  };
}
