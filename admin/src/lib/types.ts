export type ViewId =
  | "overview"
  | "fleet"
  | "telemetry"
  | "support"
  | "tenants"
  | "members"
  | "coupons"
  | "website"
  | "billing"
  | "enterprise"
  | "security";

export interface AdminSession {
  actor_email: string;
  cf_access_verified: boolean;
  auth_mode: string;
  orbit_api_configured: boolean;
  admin_allowlist_count?: number;
  admin_allowlist_emails?: string[];
}

export interface SiteDeployStatusResponse {
  site_hook_configured: boolean;
  cloud_hook_configured: boolean;
}

export interface SiteDeployTriggerResponse {
  target: "site" | "cloud" | "both" | string;
  triggered_at: string;
  actor: string;
  results: Array<{ target: string; ok: boolean; status: number }>;
}

export interface AdminMemberDto {
  member_id: string;
  tenant_id: string;
  email: string;
  name?: string | null;
  role: string;
  status: string;
  invited_by_email?: string | null;
  joined_at: string;
}

export interface AdminInviteDto {
  invite_id: string;
  tenant_id: string;
  email: string;
  role: string;
  status: string;
  invited_by_email: string;
  expires_at: string;
  accepted_at?: string | null;
  created_at: string;
}

export interface AdminMembersResponse {
  members: AdminMemberDto[];
  invites: AdminInviteDto[];
  members_total: number;
  members_has_more: boolean;
  invites_total: number;
  invites_has_more: boolean;
}

export interface AdminCreateTenantResponse {
  tenant: {
    tenant: {
      tenant_id: string;
      display_name: string;
      status: string;
      created_at: string;
    };
  };
  initial_balance_nano_usd: number;
  initial_api_key?: string | null;
  initial_api_key_prefix?: string | null;
  initial_api_key_id?: string | null;
}

export interface SigningKeyRecordDto {
  kid: string;
  public_key_b64?: string;
  signer_trust_tier: string;
  status: string;
  created_at?: string;
  revoked_at?: string | null;
  revocation_reason?: string | null;
}

export interface ReceiptKeyringResponse {
  schema_version: string;
  keys: SigningKeyRecordDto[];
}

export interface AdminAuditVerifyResponse {
  verified: boolean;
  total_entries: number;
  latest_hash: string;
  first_broken_seq_id?: number | null;
}

export interface AdminOverviewResponse {
  total_tenants: number;
  active_tenants: number;
  suspended_tenants: number;
  active_tasks: number;
  paused_tasks: number;
  failed_tasks: number;
  total_credit_float_nano_usd: number;
  total_lifetime_credited_nano_usd: number;
  total_lifetime_debited_nano_usd: number;
  total_active_api_keys: number;
  total_byok_keys: number;
  audit_chain: AdminAuditVerifyResponse;
}

export interface PlatformKillSwitchesDto {
  global_drain_mode: boolean;
  drain_reason?: string | null;
  sandbox_execution_disabled: boolean;
  sandbox_disable_reason?: string | null;
  updated_at: string;
}

export interface AdminSystemVitalsResponse {
  cpu_usage_pct: number;
  cpu_cores: number;
  memory_used_bytes: number;
  memory_total_bytes: number;
  memory_usage_pct: number;
  disk_used_bytes: number;
  disk_total_bytes: number;
  disk_usage_pct: number;
  os_name: string;
  arch: string;
  process_uptime_secs: number;
  storage_backend: string;
  active_workers: number;
  orbitd_version: string;
  oracle_watchdog_status: "healthy" | "at_risk_idle" | "resource_pressure" | string;
  signer_status?: "healthy" | "degraded" | "local_dev" | "unconfigured" | string;
  signer_active_kid?: string | null;
  signer_trust_tier?: string | null;
  quarantined_tasks_count?: number;
  conflicted_tasks_count?: number;
  scheduled_worker_cards_count?: number;
}

export interface AdminBreakGlassResponse {
  tenant_id: string;
  action: "start" | "end" | string;
  actor: string;
  expires_at?: string | null;
}

export interface AdminWorkerCardSummaryDto {
  card_id: string;
  tenant_id: string;
  slug: string;
  version_seq: number;
  card_digest: string;
  model_pin: string;
  status: string;
  schedule_eligible: boolean;
  highest_trust_tier: string;
  trust_tiers: Record<string, string>;
  created_at: string;
}

export interface AdminQuarantineWorkerCardResponse {
  card: AdminWorkerCardSummaryDto;
  quarantined_risk_classes: number;
}

export interface AdminTenantSummaryDto {
  tenant_id: string;
  display_name: string;
  status: string;
  balance_nano_usd: number;
  enforced: boolean;
  active_tasks: number;
  active_api_keys: number;
  byok_provider_count: number;
  created_at: string;
  account_type?: "individual" | "organization" | string | null;
  workspace_name?: string | null;
  organization_name?: string | null;
  onboarding_completed?: boolean;
  country_code?: string | null;
  has_gstin?: boolean;
  consent_withdrawn?: boolean;
  deletion_requested_at?: string | null;
  scheduled_purge_at?: string | null;
}

export interface AdminApiKeyMetaDto {
  key_id: string;
  name: string;
  key_prefix: string;
  roles: string[];
  expires_at?: string | null;
  revoked_at?: string | null;
  created_at: string;
}

export interface CreditLedgerEntryDto {
  entry_id: string;
  kind: string;
  amount_nano_usd: number;
  balance_after_nano_usd: number;
  external_ref?: string | null;
  description: string;
  created_at: string;
}

export interface TenantProviderKeyMetaDto {
  provider: string;
  key_hint: string;
  updated_at: string;
}

export interface AdminTenantDetailResponse {
  tenant: {
    tenant: {
      tenant_id: string;
      display_name: string;
      status: string;
      quota: {
        max_concurrent_tasks: number;
        max_monthly_spend_nano_usd: number;
        max_agents: number;
        max_api_keys: number;
      };
      created_at: string;
    };
  };
  credits: {
    tenant_id: string;
    balance_nano_usd: number;
    lifetime_credited_nano_usd: number;
    lifetime_debited_nano_usd: number;
    enforced: boolean;
    ledger: CreditLedgerEntryDto[];
  };
  byok_keys: TenantProviderKeyMetaDto[];
  guardrails: {
    tenant_id: string;
    pii_mode?: string | null;
    pii_preset?: string | null;
    daily_spend_cap_nano_usd?: number | null;
    enforce_loop_healing: boolean;
    enforce_disclosed_tool_surface?: boolean;
    updated_at: string;
  };
  api_keys: AdminApiKeyMetaDto[];
  profile?: {
    tenant_id: string;
    account_type: string;
    workspace_name: string;
    workspace_slug?: string | null;
    organization_name?: string | null;
    role_title?: string | null;
    team_size?: string | null;
    compliance_preset?: string | null;
    onboarding_completed: boolean;
    consent?: {
      consent_version: string;
      notice_purposes?: string[];
      consented_at: string;
      actor_email?: string | null;
      source_ip?: string | null;
      withdrawn_at?: string | null;
    } | null;
    deletion_requested_at?: string | null;
    scheduled_purge_at?: string | null;
    billing: {
      legal_entity_name?: string | null;
      billing_email?: string | null;
      country_code?: string | null;
      state_code?: string | null;
      billing_address?: string | null;
      phone?: string | null;
      gstin?: string | null;
    };
    updated_at: string;
  } | null;
}

export interface AdminLiveTaskDto {
  task_id: string;
  tenant_id: string;
  workflow_id: string;
  agent_id: string;
  status: string;
  attempt_epoch: number;
  priority: string;
  error_code?: string | null;
  created_at: string;
  updated_at: string;
}

export interface AdminProviderStatusDto {
  provider_id: string;
  display_name: string;
  protocol: string;
  enabled: boolean;
  builtin: boolean;
  circuit_state: string;
  manual_override_mode: string;
  manual_override_reason?: string | null;
  manual_override_expires_at?: string | null;
  ewma_latency_ms: number;
  error_rate: number;
  in_flight: number;
  cooldown_remaining_secs: number;
  total_requests: number;
  total_failures: number;
  total_rate_limits: number;
}

export interface CreditMeteringScheduleDto {
  gateway_call_nano_usd: number;
  durable_step_nano_usd: number;
  security_check_nano_usd: number;
  sandbox_exec_nano_usd: number;
  sandbox_vcpu_sec_nano_usd: number;
  storage_gb_day_nano_usd: number;
}

export interface ModelPricingOverrideDto {
  provider_id: string;
  model_id: string;
  input_nano_usd_per_token: number;
  output_nano_usd_per_token: number;
}

export interface AdminPricingResponse {
  credit_schedule: CreditMeteringScheduleDto;
  model_pricing_overrides: ModelPricingOverrideDto[];
  updated_at: string;
}

export interface SiteAnnouncementBannerDto {
  enabled: boolean;
  message: string;
  level: "info" | "warning" | "promo" | "incident" | string;
  cta_label?: string | null;
  cta_url?: string | null;
}

export interface PlatformSettingsDto {
  signup_mode: "open" | "waitlist" | "invite_only" | string;
  starter_grant_nano_usd: number;
  inr_per_usd_rate_millis: number;
  min_topup_usd_cents: number;
  min_topup_inr_paise: number;
  razorpay_enabled: boolean;
  dodo_enabled: boolean;
  announcement_banner?: SiteAnnouncementBannerDto | null;
  maintenance_mode?: boolean;
  maintenance_message?: string;
  status_override?: "auto" | "operational" | "degraded" | "maintenance" | string;
  promo_badge_text?: string;
  site_updated_at?: string;
  supplier_tax?: SupplierTaxConfigDto | null;
  updated_at: string;
}

export interface SupplierTaxConfigDto {
  legal_name: string;
  address: string;
  state_name: string;
  state_code: string;
  sac_code: string;
  gst_registered: boolean;
  supplier_gstin?: string | null;
  gst_rate_bps: number;
  prices_gst_inclusive: boolean;
  invoice_prefix: string;
}

export interface BillingInvoiceDto {
  invoice_id: string;
  invoice_number: string;
  fy_code: string;
  sequence_no: number;
  tenant_id: string;
  external_ref: string;
  provider: string;
  external_payment_id: string;
  document_kind: string;
  tax_mode: string;
  currency: string;
  taxable_minor_units: number;
  cgst_minor_units: number;
  sgst_minor_units: number;
  igst_minor_units: number;
  total_minor_units: number;
  credited_nano_usd: number;
  sac_code: string;
  reverse_charge: boolean;
  place_of_supply: string;
  issued_at: string;
}

export interface PaymentWebhookDeliveryDto {
  delivery_id: string;
  provider: string;
  event_type: string;
  external_payment_id: string;
  external_ref: string;
  tenant_id?: string | null;
  currency: string;
  amount_minor_units: number;
  computed_nano_usd: number;
  signature_verified: boolean;
  status: string;
  error_message?: string | null;
  payload_sanitized_json: Record<string, unknown>;
  replay_count: number;
  created_at: string;
  last_replayed_at?: string | null;
}

export interface EnterpriseLeadDto {
  lead_id: string;
  company_name: string;
  contact_name: string;
  email: string;
  deployment_model: string;
  estimated_agents?: number | null;
  compliance_needs: string[];
  notes?: string | null;
  status: string;
  assigned_tenant_id?: string | null;
  created_at: string;
  updated_at: string;
}

export interface EnterpriseLicenseRecordDto {
  registry_id: string;
  license_id: string;
  kid: string;
  subject: string;
  tier: string;
  status: string;
  issued_at: string;
  expires_at: string;
  grace_hours: number;
  max_tenants?: number | null;
  max_concurrent_tasks?: number | null;
  features: string[];
  deployment_binding?: string | null;
  max_orbit_version?: string | null;
  ghcr_pull_token_issued: boolean;
  eula_accepted_at?: string | null;
  notes?: string | null;
  created_at: string;
  updated_at: string;
}

export interface OfflineKeygenCommandsDto {
  powershell: string;
  bash: string;
}

export interface AdminSecurityShieldEventDto {
  seq_id: number;
  tenant_id: string;
  workflow_id: string;
  task_id?: string | null;
  event_kind: string;
  detail_json: string;
  ts: string;
}

export interface AdminSecurityShieldResponse {
  events: AdminSecurityShieldEventDto[];
  totals_by_kind: Array<{ event_kind: string; count: number }>;
}

export interface AdminAuditEntryDto {
  seq_id: number;
  entry_id: string;
  actor: string;
  actor_ip?: string | null;
  action: string;
  target_tenant_id?: string | null;
  target_resource?: string | null;
  reason: string;
  before_json?: unknown;
  after_json?: unknown;
  prev_hash: string;
  entry_hash: string;
  created_at: string;
}

// =========================================================================
// God-Mode v2 (Part 1 + Part 1B) DTO Types
// =========================================================================

export interface SupportTicketDto {
  ticket_id: string;
  tenant_id?: string | null;
  user_email: string;
  user_name?: string | null;
  source: string;
  category: string;
  severity: string;
  status: string;
  subject: string;
  description: string;
  page_url?: string | null;
  app_version?: string | null;
  request_id?: string | null;
  task_id?: string | null;
  metadata_json?: Record<string, unknown>;
  admin_notes?: string | null;
  resolution_note?: string | null;
  resolved_by?: string | null;
  created_at: string;
  updated_at: string;
  resolved_at?: string | null;
}

export interface SupportTicketsListResponse {
  tickets: SupportTicketDto[];
  total: number;
  has_more: boolean;
}

export interface ErrorGroupDto {
  fingerprint: string;
  source: string;
  error_code: string;
  http_status?: number | null;
  route?: string | null;
  title: string;
  status: string;
  occurrence_count: number;
  affected_tenants_count: number;
  first_seen_at: string;
  last_seen_at: string;
  last_tenant_id?: string | null;
  last_request_id?: string | null;
  last_task_id?: string | null;
  admin_notes?: string | null;
  resolved_at?: string | null;
}

export interface ErrorSampleDto {
  sample_id: string;
  fingerprint: string;
  tenant_id?: string | null;
  request_id?: string | null;
  task_id?: string | null;
  http_status?: number | null;
  route?: string | null;
  message: string;
  redacted_stack?: string | null;
  context_json?: Record<string, unknown>;
  occurred_at: string;
}

export interface AdminErrorsListResponse {
  groups: ErrorGroupDto[];
  total: number;
  has_more: boolean;
}

export interface AdminErrorDetailResponse {
  group: ErrorGroupDto;
  samples: ErrorSampleDto[];
}

export interface RateLimitEventDto {
  event_id: string;
  tenant_id?: string | null;
  api_key_prefix?: string | null;
  client_ip?: string | null;
  route?: string | null;
  limit_kind: string;
  observed_value?: number | null;
  limit_value?: number | null;
  retry_after_secs?: number | null;
  http_status: number;
  occurred_at: string;
}

export interface AdminRateLimitEventsResponse {
  events: RateLimitEventDto[];
  total: number;
  has_more: boolean;
}

export interface TenantRateLimitOverrideDto {
  tenant_id: string;
  rpm_limit?: number | null;
  burst_limit?: number | null;
  max_concurrent_tasks_override?: number | null;
  daily_spend_cap_override_nano_usd?: number | null;
  bypass_rate_limit: boolean;
  reason?: string | null;
  updated_by?: string | null;
  expires_at?: string | null;
  updated_at?: string | null;
  active: boolean;
}

export interface IpAccessRuleDto {
  rule_id: string;
  ip_or_cidr: string;
  action: "block" | "allow" | string;
  reason: string;
  created_by: string;
  expires_at?: string | null;
  created_at: string;
}

export interface ListIpAccessRulesResponse {
  rules: IpAccessRuleDto[];
}

export interface AnomalyTenantMetricDto {
  tenant_id: string;
  value: number;
  label?: string | null;
}

export interface AdminAnomaliesResponse {
  window_hours: number;
  top_spending_tenants: AnomalyTenantMetricDto[];
  top_erroring_tenants: AnomalyTenantMetricDto[];
  top_rate_limited_tenants: AnomalyTenantMetricDto[];
  stuck_tasks_count: number;
  conflicted_tasks_count: number;
  quarantined_tasks_count: number;
  open_regression_errors_count: number;
}

export interface TenantFeatureFlagDto {
  tenant_id: string;
  flag_key: string;
  enabled: boolean;
  reason: string;
  updated_by: string;
  updated_at: string;
}

export interface ListTenantFeatureFlagsResponse {
  flags: TenantFeatureFlagDto[];
}

export interface TenantNoticeDto {
  notice_id: string;
  target_scope: string;
  target_tenant_id?: string | null;
  level: string;
  title: string;
  message: string;
  cta_label?: string | null;
  cta_url?: string | null;
  active: boolean;
  expires_at?: string | null;
  created_by: string;
  created_at: string;
}

export interface ListTenantNoticesResponse {
  notices: TenantNoticeDto[];
}

export interface AdminBulkCancelTasksResponse {
  cancelled: string[];
  already_terminal: string[];
  not_found: string[];
  failed: Array<{ task_id: string; error: string }>;
}

export interface CouponDto {
  coupon_id: string;
  code: string;
  description: string;
  kind: "fixed_credit" | "topup_bonus_bps" | "checkout_discount_bps" | string;
  credit_amount_nano_usd: number;
  bonus_bps: number;
  discount_bps: number;
  min_topup_nano_usd: number;
  max_redemptions?: number | null;
  redeemed_count: number;
  per_tenant_limit: number;
  first_time_only: boolean;
  allowed_tenant_ids: string[];
  starts_at?: string | null;
  expires_at?: string | null;
  active: boolean;
  created_by: string;
  created_at: string;
  updated_at: string;
}

export interface AdminCouponsListResponse {
  coupons: CouponDto[];
  total: number;
  has_more: boolean;
}

export interface CouponRedemptionDto {
  redemption_id: string;
  coupon_id: string;
  code: string;
  tenant_id: string;
  kind: string;
  credited_nano_usd: number;
  applied_to_order_id?: string | null;
  ledger_entry_id?: string | null;
  redeemed_by: string;
  redeemed_at: string;
}

export interface CouponRedemptionsListResponse {
  redemptions: CouponRedemptionDto[];
}

export interface SiteCmsRevisionDto {
  revision_id: string;
  version_seq: number;
  status: string;
  content_json: Record<string, unknown>;
  change_note: string;
  created_by: string;
  published_by?: string | null;
  created_at: string;
  published_at?: string | null;
}

export interface AdminCmsRevisionsResponse {
  published?: SiteCmsRevisionDto | null;
  draft?: SiteCmsRevisionDto | null;
  history: SiteCmsRevisionDto[];
}

export interface SiteMediaAssetDto {
  media_id: string;
  slot_key?: string | null;
  alt_text: string;
  content_type: string;
  byte_size: number;
  sha256: string;
  url: string;
  uploaded_by: string;
  created_at: string;
}

export interface ListSiteMediaAssetsResponse {
  assets: SiteMediaAssetDto[];
}

export interface StatusIncidentDto {
  incident_id: string;
  title: string;
  message: string;
  severity: string;
  status: string;
  is_maintenance: boolean;
  affected_components: string[];
  updates: Array<{ at?: string; status?: string; message?: string; actor?: string }>;
  scheduled_start_at?: string | null;
  scheduled_end_at?: string | null;
  resolved_at?: string | null;
  created_by: string;
  created_at: string;
  updated_at: string;
}

export interface ListStatusIncidentsResponse {
  incidents: StatusIncidentDto[];
}

export interface ChangelogEntryDto {
  entry_id: string;
  slug: string;
  version_tag?: string | null;
  title: string;
  category: string;
  summary_md: string;
  published: boolean;
  published_at?: string | null;
  created_by: string;
  created_at: string;
  updated_at: string;
}

export interface ListChangelogResponse {
  entries: ChangelogEntryDto[];
  total: number;
  has_more: boolean;
}

export interface CreditPackDto {
  pack_id: string;
  currency: "USD" | "INR" | string;
  label: string;
  amount_minor: number;
  credit_value_nano_usd: number;
  bonus_bps: number;
  badge_text: string;
  sort_order: number;
  active: boolean;
  updated_by: string;
  updated_at: string;
}

export interface ListCreditPacksResponse {
  packs: CreditPackDto[];
}
