use orbit_core::{
    build_offline_keygen_commands, classify_vps_vitals, validate_admin_reason,
    validate_enterprise_lead_submission, validate_provider_id, AdminAuditEntry, AuthPrincipal,
    CoreError, CreditLedgerKind, CreditMeteringScheduleOverride, EnterpriseDeploymentModel,
    EnterpriseLead, EnterpriseLeadStatus, EnterpriseLicenseRecord, EnterpriseLicenseStatus,
    LicenseCommandSpec, ModelPricingOverride, PaymentProvider, PaymentWebhookDelivery,
    PlatformKillSwitches, PlatformRateOverrides, PlatformSettings, ProviderCircuitMode,
    ProviderCircuitOverride, PublicSiteConfig, Role, SignerTrustTier, SigningKeyStatus, SignupMode,
    SiteAnnouncementBanner, TaskId, TenantGuardrailPolicy, TenantId, TenantQuota, TenantRecord,
    TenantStatus, TrustTier, WebhookDeliveryStatus, WorkerCardId, DEFAULT_TENANT_ID,
};
use orbit_protocol::{
    AcceptTenantInviteRequest, AcceptTenantInviteResponse, AdminAdjustCreditsRequest,
    AdminApiKeyMetaDto, AdminAuditEntryDto, AdminAuditLogQuery, AdminAuditLogResponse,
    AdminAuditVerifyResponse, AdminBreakGlassRequest, AdminBreakGlassResponse,
    AdminCancelTaskResponse, AdminCreateEnterpriseLicenseRequest,
    AdminCreateEnterpriseLicenseResponse, AdminCreateTenantRequest, AdminCreateTenantResponse,
    AdminDeleteInviteResponse, AdminDeleteMemberResponse, AdminEnterpriseLeadsQuery,
    AdminEnterpriseLeadsResponse, AdminEnterpriseLicensesQuery, AdminEnterpriseLicensesResponse,
    AdminFleetTasksQuery, AdminFleetTasksResponse, AdminInviteDto,
    AdminLicenseCommandPreviewRequest, AdminLiveTaskDto, AdminMemberDto, AdminMembersQuery,
    AdminMembersResponse, AdminOverviewResponse, AdminPricingResponse, AdminProviderStatusDto,
    AdminProvidersResponse, AdminQuarantineWorkerCardResponse, AdminRevokeApiKeyResponse,
    AdminSecurityShieldEventDto, AdminSecurityShieldKindCountDto, AdminSecurityShieldQuery,
    AdminSecurityShieldResponse, AdminSetProviderCircuitRequest, AdminSystemVitalsResponse,
    AdminTenantDetailResponse, AdminTenantKillAllRequest, AdminTenantKillAllResponse,
    AdminTenantSummaryDto, AdminTenantsQuery, AdminTenantsResponse,
    AdminUpdateEnterpriseLeadRequest, AdminUpdateEnterpriseLicenseRequest,
    AdminUpdateMemberRoleRequest, AdminUpdateTenantQuotasRequest, AdminUpdateTenantStatusRequest,
    AdminWebhookDeliveriesQuery, AdminWebhookDeliveriesResponse, AdminWebhookReplayResponse,
    AdminWorkerCardSummaryDto, AdminWorkerCardsQuery, AdminWorkerCardsResponse, CheckoutOrderDto,
    ClaimLowBalanceAlertsRequest, ClaimLowBalanceAlertsResponse, CreateCheckoutOrderRequest,
    CreditLedgerEntryDto, CreditMeteringScheduleDto, EnterpriseLeadDto, EnterpriseLicenseRecordDto,
    IssueBillingInvoiceRequest, IssueBillingInvoiceResponse, ListBillingInvoicesResponse,
    ListUserMembershipsResponse, LowBalanceAlertCandidateDto, ModelPricingOverrideDto,
    OfflineKeygenCommandsDto, PaymentWebhookDeliveryDto, PlatformKillSwitchesDto,
    PlatformSettingsDto, PublicEnterpriseLeadRequest, PublicEnterpriseLeadResponse,
    PublicSiteConfigDto, PublicStatusResponse, ReceiptKeyringResponse,
    RecordWebhookDeliveryRequest, RevokeSigningKeyRequest, RotateSigningKeyResponse,
    SiteAnnouncementBannerDto, SteerTaskRequest, SteeringDirectiveDto, SupplierTaxConfigDto,
    TenantCreditsResponse, TenantGuardrailsResponse, TenantProviderKeyMetaDto, TenantResponse,
    TopupTenantCreditsResponse, UpdateAdminPricingRequest, UpdateCheckoutOrderRequest,
    UpdatePlatformKillSwitchesRequest, UpdatePlatformSettingsRequest,
    UpdateTenantGuardrailsRequest,
};
use orbit_state::{
    AdminAuditFilter, AdminLeadFilter, AdminLicenseFilter, AdminLiveTasksFilter,
    AdminMembersFilter, AdminSecurityShieldFilter, AdminWebhookFilter, AdminWorkerCardSummary,
    AdminWorkerCardsFilter, AppendAdminAuditParams, CreateSteeringDirectiveParams, StateError,
    UpdateEnterpriseLeadParams, UpdateEnterpriseLicenseParams,
};
use serde::Deserialize;
use time::Duration;
use uuid::Uuid;

use super::*;

fn fmt_ts(ts: OffsetDateTime) -> String {
    ts.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| ts.to_string())
}

fn role_str(r: &Role) -> &'static str {
    match r {
        Role::Admin => "admin",
        Role::Operator => "operator",
        Role::Developer => "developer",
        Role::Viewer => "viewer",
        Role::Worker => "worker",
    }
}

fn tenant_status_str(s: TenantStatus) -> &'static str {
    match s {
        TenantStatus::Active => "active",
        TenantStatus::Suspended => "suspended",
    }
}

fn require_global_admin(principal: &AuthPrincipal, rid: Option<Uuid>) -> Result<(), ApiError> {
    let is_default_tenant = principal.tenant_id.as_str() == DEFAULT_TENANT_ID;
    let is_admin = principal.roles.contains(&Role::Admin);
    if !is_default_tenant || !is_admin {
        return Err(ApiError {
            status: StatusCode::FORBIDDEN,
            body: ApiErrorResponse::new(
                "FORBIDDEN",
                "global platform admin role on default tenant is required",
                false,
                rid,
            ),
        });
    }
    Ok(())
}

fn extract_admin_reason(headers: &HeaderMap, rid: Option<Uuid>) -> Result<String, ApiError> {
    let raw = headers
        .get("x-admin-reason")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    validate_admin_reason(raw).map_err(|e| ApiError {
        status: StatusCode::BAD_REQUEST,
        body: ApiErrorResponse::new("ADMIN_REASON_REQUIRED", e.to_string(), false, rid),
    })
}

fn extract_actor_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Resolves the attributed admin actor from `X-Orbit-Admin-Actor` (set by the
/// double-lock Cloudflare Worker BFF after verifying Neon Auth + CF Access JWTs).
/// Validates bounded length (`1..=254`) and printable ASCII without control chars
/// or whitespace; falls back to `principal.subject` when absent or malformed.
fn resolve_admin_actor(headers: &HeaderMap, principal: &AuthPrincipal) -> String {
    if let Some(raw) = headers
        .get("x-orbit-admin-actor")
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 254
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b.is_ascii_control())
        {
            return trimmed.to_string();
        }
    }
    principal.subject.clone()
}

fn tenant_to_dto(t: TenantRecord) -> TenantResponse {
    TenantResponse { tenant: t }
}

fn banner_to_dto(b: SiteAnnouncementBanner) -> SiteAnnouncementBannerDto {
    SiteAnnouncementBannerDto {
        enabled: b.enabled,
        message: b.message,
        level: b.level,
        cta_label: b.cta_label,
        cta_url: b.cta_url,
    }
}

fn supplier_tax_to_dto(s: orbit_core::SupplierTaxConfig) -> SupplierTaxConfigDto {
    SupplierTaxConfigDto {
        legal_name: s.legal_name,
        address: s.address,
        state_name: s.state_name,
        state_code: s.state_code,
        sac_code: s.sac_code,
        gst_registered: s.gst_registered,
        supplier_gstin: s.supplier_gstin,
        gst_rate_bps: s.gst_rate_bps,
        prices_gst_inclusive: s.prices_gst_inclusive,
        invoice_prefix: s.invoice_prefix,
    }
}

fn settings_to_dto(s: PlatformSettings) -> PlatformSettingsDto {
    let updated_at = fmt_ts(s.updated_at);
    PlatformSettingsDto {
        signup_mode: s.signup_mode.as_str().to_string(),
        starter_grant_nano_usd: s.starter_grant_nano_usd,
        inr_per_usd_rate_millis: s.inr_per_usd_rate_millis,
        min_topup_usd_cents: s.min_topup_usd_cents,
        min_topup_inr_paise: s.min_topup_inr_paise,
        razorpay_enabled: s.razorpay_enabled,
        dodo_enabled: s.dodo_enabled,
        announcement_banner: s.announcement_banner.map(banner_to_dto),
        maintenance_mode: s.maintenance_mode,
        maintenance_message: s.maintenance_message,
        status_override: s.status_override,
        promo_badge_text: s.promo_badge_text,
        site_updated_at: updated_at.clone(),
        supplier_tax: Some(supplier_tax_to_dto(s.supplier_tax)),
        updated_at,
    }
}

fn audit_to_dto(e: AdminAuditEntry) -> AdminAuditEntryDto {
    AdminAuditEntryDto {
        seq_id: e.seq_id,
        entry_id: e.entry_id,
        actor: e.actor,
        actor_ip: e.actor_ip,
        action: e.action,
        target_tenant_id: e.target_tenant_id,
        target_resource: e.target_resource,
        reason: e.reason,
        before_json: e.before_json,
        after_json: e.after_json,
        prev_hash: e.prev_hash,
        entry_hash: e.entry_hash,
        created_at: fmt_ts(e.created_at),
    }
}

/// `GET /v1/admin/overview`
pub async fn admin_overview(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<AdminOverviewResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let (stats, verify) = tokio::try_join!(
        state.store.get_admin_overview_stats(),
        state.store.verify_admin_audit_log()
    )
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminOverviewResponse {
        total_tenants: stats.total_tenants,
        active_tenants: stats.active_tenants,
        suspended_tenants: stats.suspended_tenants,
        active_tasks: stats.active_tasks,
        paused_tasks: stats.paused_tasks,
        failed_tasks: stats.failed_tasks,
        total_credit_float_nano_usd: stats.total_credit_float_nano_usd,
        total_lifetime_credited_nano_usd: stats.total_lifetime_credited_nano_usd,
        total_lifetime_debited_nano_usd: stats.total_lifetime_debited_nano_usd,
        total_active_api_keys: stats.total_active_api_keys,
        total_byok_keys: stats.total_byok_keys,
        audit_chain: AdminAuditVerifyResponse {
            verified: verify.verified,
            total_entries: verify.total_entries,
            latest_hash: verify.latest_hash,
            first_broken_seq_id: verify.first_broken_seq_id,
        },
    }))
}

/// `GET /v1/admin/tenants`
pub async fn admin_list_tenants(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminTenantsQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminTenantsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let status_filter = match query.status.as_deref() {
        Some("active") => Some(TenantStatus::Active),
        Some("suspended") => Some(TenantStatus::Suspended),
        Some(other) => {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid tenant status filter '{other}'"),
                }),
                rid,
            ));
        }
        None => None,
    };

    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let offset = query.offset.unwrap_or(0);
    let (rows, total) = tokio::try_join!(
        state.store.list_admin_tenant_summaries(
            status_filter,
            query.search.as_deref(),
            limit,
            offset
        ),
        state
            .store
            .count_admin_tenant_summaries(status_filter, query.search.as_deref()),
    )
    .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (offset as u64).saturating_add(rows.len() as u64) < total;

    Ok(Json(AdminTenantsResponse {
        tenants: rows
            .into_iter()
            .map(|t| AdminTenantSummaryDto {
                tenant_id: t.tenant_id.to_string(),
                display_name: t.display_name,
                status: tenant_status_str(t.status).to_string(),
                balance_nano_usd: t.balance_nano_usd,
                enforced: t.enforced,
                active_tasks: t.active_tasks,
                active_api_keys: t.active_api_keys,
                byok_provider_count: t.byok_provider_count,
                created_at: fmt_ts(t.created_at),
                account_type: t.account_type,
                workspace_name: t.workspace_name,
                organization_name: t.organization_name,
                onboarding_completed: t.onboarding_completed,
                country_code: t.country_code,
                has_gstin: t.has_gstin,
                consent_withdrawn: t.consent_withdrawn,
                deletion_requested_at: t.deletion_requested_at.map(fmt_ts),
                scheduled_purge_at: t.scheduled_purge_at.map(fmt_ts),
            })
            .collect(),
        total,
        has_more,
    }))
}

/// `POST /v1/admin/tenants` — 1-click pilot tenant provisioning with optional starter credit and 1-time API key.
pub async fn admin_create_tenant(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<AdminCreateTenantRequest>,
) -> Result<(StatusCode, Json<AdminCreateTenantResponse>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();

    let display_name = req.display_name.trim().to_string();
    if display_name.is_empty() || display_name.chars().count() > 120 {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "display_name must be 1..=120 characters".to_string(),
            }),
            rid,
        ));
    }

    let raw_tid = match req
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(explicit) => explicit.to_string(),
        None => {
            let slug: String = display_name
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>()
                .trim_matches('_')
                .chars()
                .take(24)
                .collect();
            let prefix = if slug.is_empty() { "pilot" } else { &slug };
            format!(
                "pilot_{}_{}",
                prefix,
                &Uuid::new_v4().simple().to_string()[..6]
            )
        }
    };
    let tenant_id =
        TenantId::new(raw_tid).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    if state
        .store
        .get_tenant(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .is_some()
    {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            body: ApiErrorResponse::new(
                "TENANT_ALREADY_EXISTS",
                format!("tenant '{tenant_id}' already exists"),
                false,
                rid,
            ),
        });
    }

    if let Some(amt) = req.initial_credit_nano_usd {
        if amt < 0 {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: "initial_credit_nano_usd must be non-negative".to_string(),
                }),
                rid,
            ));
        }
    }

    let mut quota = TenantQuota::default();
    if let Some(max_tasks) = req.max_concurrent_tasks {
        if max_tasks == 0 {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: "max_concurrent_tasks must be >= 1".to_string(),
                }),
                rid,
            ));
        }
        quota.max_concurrent_tasks = Some(max_tasks);
    }

    if let Some(cap) = req.daily_spend_cap_nano_usd {
        if cap < 0 {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: "daily_spend_cap_nano_usd must be non-negative".to_string(),
                }),
                rid,
            ));
        }
    }

    let record = TenantRecord {
        tenant_id: tenant_id.clone(),
        display_name: display_name.clone(),
        status: TenantStatus::Active,
        quota,
        created_at: now,
    };
    let created = state
        .store
        .create_tenant(&record)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if let Some(cap) = req.daily_spend_cap_nano_usd {
        let mut guardrails = TenantGuardrailPolicy::default_for(tenant_id.clone(), now);
        guardrails.daily_spend_cap_nano_usd = Some(cap as u64);
        state
            .store
            .upsert_tenant_guardrails(&guardrails)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    if let Some(owner_email) = req
        .owner_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let normalized_email = owner_email.to_ascii_lowercase();
        if !normalized_email.contains('@') || normalized_email.chars().any(char::is_whitespace) {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: "invalid owner_email".to_string(),
                }),
                rid,
            ));
        }
        let member = orbit_core::TenantMemberRecord {
            member_id: format!("mem_{}", Uuid::new_v4().simple()),
            tenant_id: tenant_id.clone(),
            email: normalized_email,
            role: Role::Admin,
            status: "active".to_string(),
            invited_by_email: Some(resolve_admin_actor(&headers, &principal)),
            joined_at: now,
        };
        state
            .store
            .upsert_tenant_member(&member)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    let mut initial_balance_nano_usd = 0i64;
    if let Some(amt) = req.initial_credit_nano_usd.filter(|&a| a > 0) {
        let ext_ref = req
            .initial_credit_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("pilot_grant_{tenant_id}"));
        let credit_res = state
            .store
            .credit_tenant_balance_idempotent(
                &tenant_id,
                CreditLedgerKind::StarterGrant,
                amt,
                Some(&ext_ref),
                &format!("Pilot provisioning grant for {display_name}"),
                Some(true),
                now,
            )
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        initial_balance_nano_usd = credit_res.account.balance_nano_usd;
    }

    let mut initial_api_key = None;
    let mut initial_api_key_prefix = None;
    let mut initial_api_key_id = None;
    if req.mint_initial_api_key {
        let raw_label = req
            .key_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("pilot-initial-key");
        let clean_name = orbit_core::validate_key_display_name(raw_label)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        let (plaintext_key, key_prefix, key_suffix, key_hash_sha256) =
            crate::auth::generate_scoped_orbit_api_key(false);
        let key_id = Uuid::new_v4();
        let encrypted_secret_blob = state.ops.vault_master_key().and_then(|master_key| {
            let mut nonce = [0u8; 12];
            nonce.copy_from_slice(&Uuid::new_v4().as_bytes()[..12]);
            orbit_core::encrypt_tenant_secret_v2(
                &master_key,
                &nonce,
                &tenant_id,
                &key_id.to_string(),
                "orbit_api_key",
                &plaintext_key,
            )
            .ok()
            .map(|ct| {
                let mut blob = Vec::with_capacity(12 + ct.len());
                blob.extend_from_slice(&nonce);
                blob.extend_from_slice(&ct);
                blob
            })
        });
        state
            .store
            .create_api_key(orbit_state::CreateApiKeyParams {
                key_id,
                tenant_id: tenant_id.clone(),
                name: clean_name,
                project_id: None,
                key_prefix: key_prefix.clone(),
                key_suffix: Some(key_suffix),
                key_hash_sha256,
                encrypted_secret_blob,
                roles: vec![Role::Admin, Role::Developer, Role::Operator],
                expires_at: None,
                created_at: now,
            })
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        initial_api_key_id = Some(key_id.to_string());
        initial_api_key_prefix = Some(key_prefix);
        initial_api_key = Some(plaintext_key);
    }

    // Never store plaintext initial_api_key inside admin_audit_log.
    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "tenant.provision".to_string(),
            target_tenant_id: Some(tenant_id.to_string()),
            target_resource: Some("tenant".to_string()),
            reason,
            before_json: None,
            after_json: Some(serde_json::json!({
                "tenant_id": tenant_id.to_string(),
                "display_name": display_name,
                "initial_balance_nano_usd": initial_balance_nano_usd,
                "api_key_minted": initial_api_key_id.is_some(),
                "api_key_prefix": initial_api_key_prefix,
            })),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((
        StatusCode::CREATED,
        Json(AdminCreateTenantResponse {
            tenant: tenant_to_dto(created),
            initial_balance_nano_usd,
            initial_api_key,
            initial_api_key_prefix,
            initial_api_key_id,
        }),
    ))
}

fn parse_admin_member_role_param(raw: &str, rid: Option<Uuid>) -> Result<Role, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" | "owner" => Ok(Role::Admin),
        "operator" => Ok(Role::Operator),
        "developer" | "member" => Ok(Role::Developer),
        "viewer" => Ok(Role::Viewer),
        other => Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: format!(
                    "invalid role '{other}' (expected admin|operator|developer|viewer)"
                ),
            }),
            rid,
        )),
    }
}

/// `GET /v1/admin/members` — cross-tenant directory of active members and pending invites.
pub async fn admin_list_members(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminMembersQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminMembersResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let role_filter = query
        .role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| parse_admin_member_role_param(raw, rid).map(|r| role_str(&r).to_string()))
        .transpose()?;

    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let page = state
        .store
        .list_admin_members_paged(&AdminMembersFilter {
            tenant_id: query.tenant_id.filter(|s| !s.trim().is_empty()),
            search: query.search.filter(|s| !s.trim().is_empty()),
            role: role_filter,
            limit,
            offset,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let members_has_more =
        (offset as u64).saturating_add(page.members.len() as u64) < page.members_total;
    let invites_has_more =
        (offset as u64).saturating_add(page.invites.len() as u64) < page.invites_total;

    Ok(Json(AdminMembersResponse {
        members: page
            .members
            .into_iter()
            .map(|m| AdminMemberDto {
                member_id: m.member_id,
                tenant_id: m.tenant_id.to_string(),
                email: m.email,
                name: None,
                role: role_str(&m.role).to_string(),
                status: m.status,
                invited_by_email: m.invited_by_email,
                joined_at: fmt_ts(m.joined_at),
            })
            .collect(),
        invites: page
            .invites
            .into_iter()
            .map(|i| AdminInviteDto {
                invite_id: i.invite_id,
                tenant_id: i.tenant_id.to_string(),
                email: i.email,
                role: role_str(&i.role).to_string(),
                status: i.status.as_str().to_string(),
                invited_by_email: i.invited_by_email,
                expires_at: fmt_ts(i.expires_at),
                accepted_at: i.accepted_at.map(fmt_ts),
                created_at: fmt_ts(i.created_at),
            })
            .collect(),
        members_total: page.members_total,
        members_has_more,
        invites_total: page.invites_total,
        invites_has_more,
    }))
}

fn map_member_mutation_error(e: StateError, rid: Option<Uuid>) -> ApiError {
    if let StateError::Core(CoreError::InvalidInput { ref reason }) = e {
        if reason.contains("LAST_ADMIN_PROTECTED") {
            return ApiError {
                status: StatusCode::CONFLICT,
                body: ApiErrorResponse::new(
                    "LAST_ADMIN_PROTECTED",
                    "Cannot demote or remove the last active admin of this tenant without force=true",
                    false,
                    rid,
                ),
            };
        }
    }
    ApiError::from_state(e, rid)
}

/// `PATCH /v1/admin/tenants/{tenant_id}/members/{member_id}` — update member role.
pub async fn admin_update_tenant_member_role(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id_raw, member_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<AdminUpdateMemberRoleRequest>,
) -> Result<Json<AdminMemberDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let new_role = parse_admin_member_role_param(&req.role, rid)?;
    let now = state.ops.clock.now();

    let (updated, prev_role) = state
        .store
        .update_admin_tenant_member_role(&tenant_id, &member_id, new_role, req.force)
        .await
        .map_err(|e| map_member_mutation_error(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("member '{member_id}' in tenant '{tenant_id}'")),
                rid,
            )
        })?;

    append_admin_audit(
        &state,
        &principal,
        &headers,
        "tenant.member.role_update",
        Some(tenant_id.as_str()),
        Some(&format!("member:{member_id}")),
        &reason,
        Some(serde_json::json!({ "role": role_str(&prev_role), "email": updated.email })),
        Some(serde_json::json!({ "role": role_str(&updated.role), "force": req.force })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminMemberDto {
        member_id: updated.member_id,
        tenant_id: updated.tenant_id.to_string(),
        email: updated.email,
        name: None,
        role: role_str(&updated.role).to_string(),
        status: updated.status,
        invited_by_email: updated.invited_by_email,
        joined_at: fmt_ts(updated.joined_at),
    }))
}

/// `DELETE /v1/admin/tenants/{tenant_id}/members/{member_id}` — remove a member from a tenant.
pub async fn admin_delete_tenant_member(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id_raw, member_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<AdminDeleteMemberResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = state.ops.clock.now();

    let removed = state
        .store
        .remove_admin_tenant_member(&tenant_id, &member_id, false)
        .await
        .map_err(|e| map_member_mutation_error(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("member '{member_id}' in tenant '{tenant_id}'")),
                rid,
            )
        })?;

    append_admin_audit(
        &state,
        &principal,
        &headers,
        "tenant.member.remove",
        Some(tenant_id.as_str()),
        Some(&format!("member:{member_id}")),
        &reason,
        Some(serde_json::json!({ "email": removed.email, "role": role_str(&removed.role), "status": "active" })),
        Some(serde_json::json!({ "status": "removed" })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminDeleteMemberResponse {
        tenant_id: tenant_id.to_string(),
        member_id,
        removed: true,
    }))
}

/// `DELETE /v1/admin/tenants/{tenant_id}/invites/{invite_id}` — revoke a pending team invite.
pub async fn admin_delete_tenant_invite(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id_raw, invite_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<AdminDeleteInviteResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = state.ops.clock.now();

    let revoked = state
        .store
        .revoke_admin_tenant_invite(&tenant_id, &invite_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!(
                    "pending invite '{invite_id}' in tenant '{tenant_id}'"
                )),
                rid,
            )
        })?;

    append_admin_audit(
        &state,
        &principal,
        &headers,
        "tenant.invite.revoke",
        Some(tenant_id.as_str()),
        Some(&format!("invite:{invite_id}")),
        &reason,
        Some(serde_json::json!({ "email": revoked.email, "role": role_str(&revoked.role), "status": "pending" })),
        Some(serde_json::json!({ "status": "revoked" })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminDeleteInviteResponse {
        tenant_id: tenant_id.to_string(),
        invite_id,
        revoked: true,
    }))
}

fn require_attached_signer(
    state: &AppState,
    rid: Option<Uuid>,
) -> Result<std::sync::Arc<dyn orbit_signer::ReceiptSigner>, ApiError> {
    state
        .ops
        .receipt_signer
        .read()
        .ok()
        .and_then(|g| g.clone())
        .ok_or_else(|| ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: ApiErrorResponse::new(
                "SIGNER_UNCONFIGURED",
                "orbit-signer is not attached on this orbitd instance",
                false,
                rid,
            ),
        })
}

/// `GET /v1/admin/signer/keys` — lists public verifying keys from the attached `orbit-signer`.
pub async fn admin_list_signer_keys(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ReceiptKeyringResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let signer = require_attached_signer(&state, rid)?;
    let keys = signer
        .list_public_keys()
        .await
        .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?;
    Ok(Json(ReceiptKeyringResponse {
        schema_version: orbit_core::RECEIPT_SCHEMA_VERSION.to_string(),
        keys,
    }))
}

/// `POST /v1/admin/signer/keys/rotate` — rotates the active receipt signing key with audit entry.
pub async fn admin_rotate_signer_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<RotateSigningKeyResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let signer = require_attached_signer(&state, rid)?;
    let now = state.ops.clock.now();
    let active_key = signer
        .rotate_key()
        .await
        .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?;

    let all_keys = signer.list_public_keys().await.unwrap_or_default();
    for k in &all_keys {
        let _ = state
            .store
            .upsert_receipt_signing_key(&principal.tenant_id, k)
            .await;
    }

    append_admin_audit(
        &state,
        &principal,
        &headers,
        "signer.key.rotate",
        None,
        Some(&format!("signer_kid:{}", active_key.kid)),
        &reason,
        None,
        Some(serde_json::json!({
            "kid": active_key.kid,
            "trust_tier": active_key.signer_trust_tier.as_str(),
            "status": "active",
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(RotateSigningKeyResponse { active_key }))
}

/// `POST /v1/admin/signer/keys/{kid}/revoke` — revokes a receipt signing key with audit entry.
pub async fn admin_revoke_signer_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(kid): Path<String>,
    headers: HeaderMap,
    body: Option<Json<RevokeSigningKeyRequest>>,
) -> Result<Json<orbit_core::SigningKeyRecord>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let signer = require_attached_signer(&state, rid)?;
    let now = state.ops.clock.now();
    let revoke_reason = body
        .map(|b| b.0.reason)
        .filter(|r| !r.trim().is_empty())
        .unwrap_or_else(|| reason.clone());

    let revoked = signer
        .revoke_key(&kid, &revoke_reason)
        .await
        .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?;
    let _ = state
        .store
        .upsert_receipt_signing_key(&principal.tenant_id, &revoked)
        .await;

    append_admin_audit(
        &state,
        &principal,
        &headers,
        "signer.key.revoke",
        None,
        Some(&format!("signer_kid:{kid}")),
        &reason,
        Some(serde_json::json!({ "kid": kid, "status": "active" })),
        Some(serde_json::json!({ "kid": revoked.kid, "status": "revoked" })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(revoked))
}

/// `GET /v1/admin/tenants/{tenant_id}`
pub async fn admin_get_tenant(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_raw): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AdminTenantDetailResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = state.ops.clock.now();
    let default_enforced = state
        .ops
        .cloud_credits_enabled
        .load(std::sync::atomic::Ordering::Relaxed);

    let tenant = state
        .store
        .get_tenant(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("tenant {tenant_id}")), rid)
        })?;

    let (account, ledger, byok_keys, guardrails_opt, api_keys, profile_opt) = tokio::try_join!(
        state
            .store
            .get_or_create_credit_account(&tenant_id, default_enforced, now),
        state.store.list_credit_ledger(&tenant_id, 50),
        state.store.list_tenant_provider_keys(&tenant_id),
        state.store.get_tenant_guardrails(&tenant_id),
        state.store.list_api_keys_for_tenant(&tenant_id),
        state.store.get_tenant_profile(&tenant_id),
    )
    .map_err(|e| ApiError::from_state(e, rid))?;

    let guardrails = guardrails_opt
        .unwrap_or_else(|| TenantGuardrailPolicy::default_for(tenant_id.clone(), now));

    let (in_grace, grace_ends_at) = match account.soft_grace_started_at {
        Some(start) if account.balance_nano_usd <= 0 && account.grace_hours > 0 => {
            let end = start + Duration::hours(i64::from(account.grace_hours));
            (now < end, Some(fmt_ts(end)))
        }
        _ => (false, None),
    };

    Ok(Json(AdminTenantDetailResponse {
        tenant: tenant_to_dto(tenant),
        credits: TenantCreditsResponse {
            tenant_id: account.tenant_id.to_string(),
            balance_nano_usd: account.balance_nano_usd,
            lifetime_credited_nano_usd: account.lifetime_credited_nano_usd,
            lifetime_debited_nano_usd: account.lifetime_debited_nano_usd,
            in_grace_period: in_grace,
            grace_ends_at,
            enforced: account.enforced,
            ledger: ledger
                .into_iter()
                .map(|e| CreditLedgerEntryDto {
                    entry_id: e.entry_id.to_string(),
                    kind: e.kind.as_str().to_string(),
                    amount_nano_usd: e.amount_nano_usd,
                    balance_after_nano_usd: e.balance_after_nano_usd,
                    external_ref: e.external_ref,
                    description: e.description,
                    created_at: fmt_ts(e.created_at),
                })
                .collect(),
        },
        byok_keys: byok_keys
            .into_iter()
            .map(|k| TenantProviderKeyMetaDto {
                key_id: k.key_id,
                name: k.name,
                provider: k.provider,
                key_hint: k.key_hint,
                key_version: k.key_version,
                priority_rank: k.priority_rank,
                enabled: k.enabled,
                role_tags: k.role_tags,
                starting_balance_nano_usd: k.starting_balance_nano_usd,
                provider_reported_remaining_nano_usd: k.provider_reported_remaining_nano_usd,
                last_health_status: k.last_health_status,
                last_health_http_status: k.last_health_http_status,
                last_health_message: k.last_health_message,
                last_health_checked_at: k.last_health_checked_at.map(fmt_ts),
                created_at: fmt_ts(k.created_at),
                updated_at: fmt_ts(k.updated_at),
            })
            .collect(),
        guardrails: TenantGuardrailsResponse {
            tenant_id: guardrails.tenant_id.to_string(),
            pii_mode: guardrails.pii_mode,
            pii_preset: guardrails.pii_preset,
            daily_spend_cap_nano_usd: guardrails.daily_spend_cap_nano_usd,
            enforce_loop_healing: guardrails.enforce_loop_healing,
            enforce_disclosed_tool_surface: guardrails.enforce_disclosed_tool_surface,
            updated_at: fmt_ts(guardrails.updated_at),
        },
        api_keys: api_keys
            .into_iter()
            .map(|k| AdminApiKeyMetaDto {
                key_id: k.key_id.to_string(),
                name: k.name,
                key_prefix: k.key_prefix,
                roles: k.roles.iter().map(|r| role_str(r).to_string()).collect(),
                expires_at: k.expires_at.map(fmt_ts),
                revoked_at: k.revoked_at.map(fmt_ts),
                created_at: fmt_ts(k.created_at),
            })
            .collect(),
        profile: profile_opt.map(super::cloud::tenant_profile_to_dto),
    }))
}

/// `POST /v1/admin/tenants/{tenant_id}/status`
pub async fn admin_update_tenant_status(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_raw): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AdminUpdateTenantStatusRequest>,
) -> Result<Json<TenantResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let target_status = match req.status.as_str() {
        "active" => TenantStatus::Active,
        "suspended" => TenantStatus::Suspended,
        other => {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid tenant status '{other}'"),
                }),
                rid,
            ));
        }
    };

    let now = state.ops.clock.now();
    let before = state
        .store
        .get_tenant(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("tenant {tenant_id}")), rid)
        })?;

    let updated = state
        .store
        .update_tenant_status_and_quotas(&tenant_id, Some(target_status), None, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: if target_status == TenantStatus::Suspended {
                "tenant.suspend".to_string()
            } else {
                "tenant.restore".to_string()
            },
            target_tenant_id: Some(tenant_id.to_string()),
            target_resource: Some("status".to_string()),
            reason,
            before_json: Some(serde_json::json!({ "status": tenant_status_str(before.status) })),
            after_json: Some(serde_json::json!({ "status": tenant_status_str(updated.status) })),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(tenant_to_dto(updated)))
}

/// `PUT /v1/admin/tenants/{tenant_id}/quotas`
pub async fn admin_update_tenant_quotas(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_raw): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AdminUpdateTenantQuotasRequest>,
) -> Result<Json<TenantResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let before = state
        .store
        .get_tenant(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("tenant {tenant_id}")), rid)
        })?;

    let new_quota = TenantQuota {
        max_concurrent_tasks: req
            .max_concurrent_tasks
            .or(before.quota.max_concurrent_tasks),
        max_monthly_spend_nano_usd: req
            .max_monthly_spend_nano_usd
            .or(before.quota.max_monthly_spend_nano_usd),
        max_agents: req.max_agents.or(before.quota.max_agents),
        max_api_keys: req.max_api_keys.or(before.quota.max_api_keys),
    };

    let updated = state
        .store
        .update_tenant_status_and_quotas(&tenant_id, None, Some(&new_quota), now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "tenant.quotas.update".to_string(),
            target_tenant_id: Some(tenant_id.to_string()),
            target_resource: Some("quotas".to_string()),
            reason,
            before_json: serde_json::to_value(&before.quota).ok(),
            after_json: serde_json::to_value(&updated.quota).ok(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(tenant_to_dto(updated)))
}

/// `PUT /v1/admin/tenants/{tenant_id}/guardrails`
pub async fn admin_update_tenant_guardrails(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_raw): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateTenantGuardrailsRequest>,
) -> Result<Json<TenantGuardrailsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = state.ops.clock.now();

    let before = state
        .store
        .get_tenant_guardrails(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .unwrap_or_else(|| TenantGuardrailPolicy::default_for(tenant_id.clone(), now));

    let next = TenantGuardrailPolicy {
        tenant_id: tenant_id.clone(),
        pii_mode: req.pii_mode.or_else(|| before.pii_mode.clone()),
        pii_preset: req.pii_preset.or_else(|| before.pii_preset.clone()),
        daily_spend_cap_nano_usd: req
            .daily_spend_cap_nano_usd
            .or(before.daily_spend_cap_nano_usd),
        enforce_loop_healing: req
            .enforce_loop_healing
            .unwrap_or(before.enforce_loop_healing),
        enforce_disclosed_tool_surface: req
            .enforce_disclosed_tool_surface
            .unwrap_or(before.enforce_disclosed_tool_surface),
        updated_at: now,
    };

    let saved = state
        .store
        .upsert_tenant_guardrails(&next)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "tenant.guardrails.update".to_string(),
            target_tenant_id: Some(tenant_id.to_string()),
            target_resource: Some("guardrails".to_string()),
            reason,
            before_json: serde_json::to_value(&before).ok(),
            after_json: serde_json::to_value(&saved).ok(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(TenantGuardrailsResponse {
        tenant_id: saved.tenant_id.to_string(),
        pii_mode: saved.pii_mode,
        pii_preset: saved.pii_preset,
        daily_spend_cap_nano_usd: saved.daily_spend_cap_nano_usd,
        enforce_loop_healing: saved.enforce_loop_healing,
        enforce_disclosed_tool_surface: saved.enforce_disclosed_tool_surface,
        updated_at: fmt_ts(saved.updated_at),
    }))
}

/// `POST /v1/admin/tenants/{tenant_id}/api-keys/{key_id}/revoke`
pub async fn admin_revoke_tenant_api_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id_raw, key_id_raw)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<AdminRevokeApiKeyResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let key_id = Uuid::parse_str(&key_id_raw).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "invalid key_id UUID".to_string(),
            }),
            rid,
        )
    })?;

    let keys = state
        .store
        .list_api_keys_for_tenant(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let target_key = keys
        .into_iter()
        .find(|k| k.key_id == key_id)
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("api_key {key_id} for tenant {tenant_id}")),
                rid,
            )
        })?;

    let now = state.ops.clock.now();
    let revoked_key = state
        .store
        .revoke_api_key(&tenant_id, key_id, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let revoked = revoked_key.revoked_at.is_some();

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "tenant.api_key.revoke".to_string(),
            target_tenant_id: Some(tenant_id.to_string()),
            target_resource: Some(format!("api_key:{key_id}")),
            reason,
            before_json: Some(serde_json::json!({
                "key_id": key_id.to_string(),
                "key_prefix": target_key.key_prefix,
                "revoked": target_key.revoked_at.is_some(),
            })),
            after_json: Some(serde_json::json!({
                "key_id": key_id.to_string(),
                "revoked": revoked,
            })),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminRevokeApiKeyResponse {
        tenant_id: tenant_id.to_string(),
        key_id: key_id.to_string(),
        revoked,
    }))
}

/// `POST /v1/admin/tenants/{tenant_id}/credits/adjust`
pub async fn admin_adjust_tenant_credits(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_raw): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AdminAdjustCreditsRequest>,
) -> Result<Json<TopupTenantCreditsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let kind = match req.kind.as_str() {
        "starter_grant" => CreditLedgerKind::StarterGrant,
        "top_up" => CreditLedgerKind::TopUp,
        "refund" => CreditLedgerKind::Refund,
        "adjustment" => CreditLedgerKind::Adjustment,
        other => {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid credit adjust kind '{other}'"),
                }),
                rid,
            ));
        }
    };

    if req.amount_nano_usd == 0 {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "amount_nano_usd must be non-zero".to_string(),
            }),
            rid,
        ));
    }
    if req.amount_nano_usd < 0 && kind != CreditLedgerKind::Adjustment {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: format!(
                    "negative amount_nano_usd is only allowed for kind 'adjustment', got '{}'",
                    kind.as_str()
                ),
            }),
            rid,
        ));
    }

    let now = state.ops.clock.now();
    let res = state
        .store
        .credit_tenant_balance_idempotent(
            &tenant_id,
            kind,
            req.amount_nano_usd,
            Some(req.external_ref.trim()).filter(|s| !s.is_empty()),
            &req.description,
            req.enforce_credits,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let before_balance = if res.idempotent_replay {
        res.account.balance_nano_usd
    } else {
        res.account
            .balance_nano_usd
            .saturating_sub(res.entry.amount_nano_usd)
    };

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "tenant.credits.adjust".to_string(),
            target_tenant_id: Some(tenant_id.to_string()),
            target_resource: Some(format!("credits:{}", req.external_ref)),
            reason,
            before_json: Some(serde_json::json!({
                "balance_nano_usd": before_balance,
            })),
            after_json: Some(serde_json::json!({
                "kind": kind.as_str(),
                "amount_nano_usd": req.amount_nano_usd,
                "balance_nano_usd": res.account.balance_nano_usd,
                "idempotent_replay": res.idempotent_replay,
            })),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(TopupTenantCreditsResponse {
        tenant_id: res.account.tenant_id.to_string(),
        balance_nano_usd: res.account.balance_nano_usd,
        idempotent_replay: res.idempotent_replay,
        entry: CreditLedgerEntryDto {
            entry_id: res.entry.entry_id.to_string(),
            kind: res.entry.kind.as_str().to_string(),
            amount_nano_usd: res.entry.amount_nano_usd,
            balance_after_nano_usd: res.entry.balance_after_nano_usd,
            external_ref: res.entry.external_ref,
            description: res.entry.description,
            created_at: fmt_ts(res.entry.created_at),
        },
    }))
}

/// `GET /v1/admin/audit-log`
pub async fn admin_list_audit_log(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminAuditLogQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminAuditLogResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let filter = AdminAuditFilter {
        limit: query.limit.unwrap_or(100).clamp(1, 1000),
        offset: query.offset.unwrap_or(0),
        action: query.action,
        target_tenant_id: query.tenant_id,
        ascending: false,
    };
    let (entries, total) = tokio::try_join!(
        state.store.list_admin_audit_entries(&filter),
        state.store.count_admin_audit_entries(&filter),
    )
    .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (filter.offset as u64).saturating_add(entries.len() as u64) < total;

    Ok(Json(AdminAuditLogResponse {
        entries: entries.into_iter().map(audit_to_dto).collect(),
        total,
        has_more,
    }))
}

/// `GET /v1/admin/audit-log/verify`
pub async fn admin_verify_audit_log(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<AdminAuditVerifyResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let report = state
        .store
        .verify_admin_audit_log()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminAuditVerifyResponse {
        verified: report.verified,
        total_entries: report.total_entries,
        latest_hash: report.latest_hash,
        first_broken_seq_id: report.first_broken_seq_id,
    }))
}

/// `GET /v1/admin/platform-settings`
pub async fn admin_get_platform_settings(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<PlatformSettingsDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let settings = state
        .store
        .get_platform_settings(state.ops.clock.now())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(settings_to_dto(settings)))
}

/// `PUT /v1/admin/platform-settings`
pub async fn admin_update_platform_settings(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<UpdatePlatformSettingsRequest>,
) -> Result<Json<PlatformSettingsDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();

    let before = state
        .store
        .get_platform_settings(now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let signup_mode = match req.signup_mode.as_deref() {
        Some("open") => SignupMode::Open,
        Some("waitlist") => SignupMode::Waitlist,
        Some("invite_only") => SignupMode::InviteOnly,
        Some(other) => {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid signup_mode '{other}'"),
                }),
                rid,
            ));
        }
        None => before.signup_mode,
    };

    let announcement_banner = if req.clear_announcement_banner.unwrap_or(false) {
        None
    } else if let Some(b) = req.announcement_banner {
        Some(SiteAnnouncementBanner {
            enabled: b.enabled,
            message: b.message,
            level: b.level,
            cta_label: b.cta_label,
            cta_url: b.cta_url,
        })
    } else {
        before.announcement_banner.clone()
    };

    let mut supplier_tax = match req.supplier_tax {
        Some(st) => orbit_core::SupplierTaxConfig {
            legal_name: st.legal_name,
            address: st.address,
            state_name: st.state_name,
            state_code: st.state_code,
            sac_code: st.sac_code,
            gst_registered: st.gst_registered,
            supplier_gstin: st.supplier_gstin,
            gst_rate_bps: st.gst_rate_bps,
            prices_gst_inclusive: st.prices_gst_inclusive,
            invoice_prefix: st.invoice_prefix,
        },
        None => before.supplier_tax.clone(),
    };
    supplier_tax
        .validate_and_normalize()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let next = PlatformSettings {
        signup_mode,
        starter_grant_nano_usd: req
            .starter_grant_nano_usd
            .unwrap_or(before.starter_grant_nano_usd),
        inr_per_usd_rate_millis: req
            .inr_per_usd_rate_millis
            .unwrap_or(before.inr_per_usd_rate_millis),
        min_topup_usd_cents: req
            .min_topup_usd_cents
            .unwrap_or(before.min_topup_usd_cents),
        min_topup_inr_paise: req
            .min_topup_inr_paise
            .unwrap_or(before.min_topup_inr_paise),
        razorpay_enabled: req.razorpay_enabled.unwrap_or(before.razorpay_enabled),
        dodo_enabled: req.dodo_enabled.unwrap_or(before.dodo_enabled),
        announcement_banner,
        maintenance_mode: req.maintenance_mode.unwrap_or(before.maintenance_mode),
        maintenance_message: req
            .maintenance_message
            .map(|m| m.trim().to_string())
            .unwrap_or_else(|| before.maintenance_message.clone()),
        status_override: req
            .status_override
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_else(|| before.status_override.clone()),
        promo_badge_text: req
            .promo_badge_text
            .map(|p| p.trim().to_string())
            .unwrap_or_else(|| before.promo_badge_text.clone()),
        supplier_tax,
        updated_at: now,
    };

    let saved = state
        .store
        .upsert_platform_settings(&next)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "platform_settings.update".to_string(),
            target_tenant_id: None,
            target_resource: Some("platform_settings".to_string()),
            reason,
            before_json: serde_json::to_value(&before).ok(),
            after_json: serde_json::to_value(&saved).ok(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(settings_to_dto(saved)))
}

/// `GET /v1/public/site-config` (unauthenticated safe read-only projection)
pub async fn public_site_config(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let rid = req_id(&headers);
    let settings = state
        .store
        .get_platform_settings(state.ops.clock.now())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let public_cfg = PublicSiteConfig::from(&settings);
    let site_updated_at = fmt_ts(public_cfg.updated_at);
    Ok((
        [(axum::http::header::CACHE_CONTROL, "public, max-age=30")],
        Json(PublicSiteConfigDto {
            signup_mode: public_cfg.signup_mode.as_str().to_string(),
            razorpay_enabled: public_cfg.razorpay_enabled,
            dodo_enabled: public_cfg.dodo_enabled,
            min_topup_usd_cents: public_cfg.min_topup_usd_cents,
            min_topup_inr_paise: public_cfg.min_topup_inr_paise,
            announcement_banner: public_cfg.announcement_banner.map(banner_to_dto),
            maintenance_mode: public_cfg.maintenance_mode,
            maintenance_message: public_cfg.maintenance_message,
            status_override: public_cfg.status_override,
            promo_badge_text: public_cfg.promo_badge_text,
            site_updated_at,
        }),
    ))
}

fn kill_switches_to_dto(ks: PlatformKillSwitches) -> PlatformKillSwitchesDto {
    PlatformKillSwitchesDto {
        global_drain_mode: ks.global_drain_mode,
        drain_reason: ks.drain_reason,
        sandbox_execution_disabled: ks.sandbox_execution_disabled,
        sandbox_disable_reason: ks.sandbox_disable_reason,
        updated_at: fmt_ts(ks.updated_at),
    }
}

/// `GET /v1/admin/kill-switches`
pub async fn admin_get_kill_switches(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<PlatformKillSwitchesDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let ks = state
        .store
        .get_platform_kill_switches(state.ops.clock.now())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(kill_switches_to_dto(ks)))
}

/// `PUT /v1/admin/kill-switches`
pub async fn admin_update_kill_switches(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<UpdatePlatformKillSwitchesRequest>,
) -> Result<Json<PlatformKillSwitchesDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();

    let before = state
        .store
        .get_platform_kill_switches(now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let drain_reason = if req.clear_drain_reason.unwrap_or(false) {
        None
    } else {
        req.drain_reason.or_else(|| before.drain_reason.clone())
    };
    let sandbox_disable_reason = if req.clear_sandbox_disable_reason.unwrap_or(false) {
        None
    } else {
        req.sandbox_disable_reason
            .or_else(|| before.sandbox_disable_reason.clone())
    };

    let next = PlatformKillSwitches {
        global_drain_mode: req.global_drain_mode.unwrap_or(before.global_drain_mode),
        drain_reason,
        sandbox_execution_disabled: req
            .sandbox_execution_disabled
            .unwrap_or(before.sandbox_execution_disabled),
        sandbox_disable_reason,
        updated_at: now,
    };

    let saved = state
        .store
        .upsert_platform_kill_switches(&next)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state.ops.apply_kill_switches(saved.clone());

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "platform.kill_switches.update".to_string(),
            target_tenant_id: None,
            target_resource: Some("platform_kill_switches".to_string()),
            reason,
            before_json: serde_json::to_value(&before).ok(),
            after_json: serde_json::to_value(&saved).ok(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(kill_switches_to_dto(saved)))
}

/// `GET /v1/admin/fleet/tasks`
pub async fn admin_list_fleet_tasks(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminFleetTasksQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminFleetTasksResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let filter = AdminLiveTasksFilter {
        tenant_id: query.tenant_id,
        status: query.status,
        limit: query.limit.unwrap_or(100).clamp(1, 200),
        offset: query.offset.unwrap_or(0),
    };
    let (rows, total) = tokio::try_join!(
        state.store.list_admin_live_tasks(&filter),
        state.store.count_admin_live_tasks(&filter),
    )
    .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (filter.offset as u64).saturating_add(rows.len() as u64) < total;

    Ok(Json(AdminFleetTasksResponse {
        tasks: rows
            .into_iter()
            .map(|t| AdminLiveTaskDto {
                task_id: t.task_id.to_string(),
                tenant_id: t.tenant_id.to_string(),
                workflow_id: t.workflow_id.to_string(),
                agent_id: t.agent_id.to_string(),
                status: t.status,
                attempt_epoch: t.attempt_epoch.as_u64(),
                priority: t.priority,
                error_code: t.error_code,
                created_at: fmt_ts(t.created_at),
                updated_at: fmt_ts(t.updated_at),
            })
            .collect(),
        total,
        has_more,
    }))
}

/// `POST /v1/admin/tenants/{tenant_id}/kill-all`
pub async fn admin_tenant_kill_all(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_raw): Path<String>,
    headers: HeaderMap,
    body: Option<Json<AdminTenantKillAllRequest>>,
) -> Result<Json<AdminTenantKillAllResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = state.ops.clock.now();

    let _tenant = state
        .store
        .get_tenant(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("tenant {tenant_id}")), rid)
        })?;

    let running_tasks = state
        .store
        .list_tasks_for_tenant(&tenant_id, Some(orbit_core::TaskState::Running), 500)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut supervisor_cancelled = 0u64;
    for task in running_tasks {
        if state
            .supervisor
            .cancel_task(task.record.id, reason.clone())
            .await
            .is_ok()
        {
            supervisor_cancelled += 1;
        }
    }

    let mut kill_res = state
        .store
        .cancel_all_active_tasks_for_tenant(&tenant_id, &reason, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    kill_res.cancelled_tasks += supervisor_cancelled;

    let suspend = body.and_then(|b| b.0.suspend_tenant).unwrap_or(false);
    if suspend {
        state
            .store
            .update_tenant_status_and_quotas(&tenant_id, Some(TenantStatus::Suspended), None, now)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "tenant.kill_all".to_string(),
            target_tenant_id: Some(tenant_id.to_string()),
            target_resource: Some("tasks".to_string()),
            reason,
            before_json: None,
            after_json: Some(serde_json::json!({
                "cancelled_tasks": kill_res.cancelled_tasks,
                "released_leases": kill_res.released_leases,
                "tenant_suspended": suspend,
            })),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminTenantKillAllResponse {
        tenant_id: tenant_id.to_string(),
        cancelled_tasks: kill_res.cancelled_tasks,
        released_leases: kill_res.released_leases,
        tenant_suspended: suspend,
    }))
}

/// `POST /v1/admin/tasks/{task_id}/steer`
pub async fn admin_steer_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(task_id_raw): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SteerTaskRequest>,
) -> Result<(StatusCode, Json<SteeringDirectiveDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tid_uuid = Uuid::parse_str(&task_id_raw).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "invalid task_id UUID".to_string(),
            }),
            rid,
        )
    })?;
    let task_id = TaskId::from_uuid(tid_uuid);
    let trimmed = req.message.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "steering message must be 1..=4096 characters".to_string(),
            }),
            rid,
        ));
    }

    let stored = state
        .store
        .get_task(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
        })?;
    if stored.record.state.is_terminal() {
        return Err(ApiError::from_state(
            StateError::InvalidState(format!(
                "cannot steer terminal task in state {}",
                stored.record.state
            )),
            rid,
        ));
    }
    let task_tenant = state
        .store
        .get_task_tenant(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("tenant mapping for task {task_id}")),
                rid,
            )
        })?;
    let now = state.ops.clock.now();

    let dir = state
        .store
        .enqueue_steering_directive(CreateSteeringDirectiveParams {
            tenant_id: task_tenant.clone(),
            task_id,
            source: "admin".to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            message: trimmed.to_string(),
            persistent: req.persistent,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "task.steer".to_string(),
            target_tenant_id: Some(task_tenant.to_string()),
            target_resource: Some(format!("task:{task_id}")),
            reason,
            before_json: None,
            after_json: Some(serde_json::json!({
                "directive_id": dir.directive_id,
                "persistent": dir.persistent,
            })),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((
        StatusCode::CREATED,
        Json(SteeringDirectiveDto {
            directive_id: dir.directive_id.to_string(),
            task_id: dir.task_id.to_string(),
            source: dir.source,
            actor: dir.actor,
            message: dir.message,
            status: dir.status,
            persistent: dir.persistent,
            created_at: fmt_ts(dir.created_at),
            consumed_at: dir.consumed_at.map(fmt_ts),
            consumed_attempt_epoch: dir.consumed_attempt_epoch,
        }),
    ))
}

/// `POST /v1/admin/tasks/{task_id}/cancel`
pub async fn admin_cancel_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(task_id_raw): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AdminCancelTaskResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tid_uuid = Uuid::parse_str(&task_id_raw).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "invalid task_id UUID".to_string(),
            }),
            rid,
        )
    })?;
    let task_id = TaskId::from_uuid(tid_uuid);
    let stored = state
        .store
        .get_task(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
        })?;
    let task_tenant = state
        .store
        .get_task_tenant(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("tenant mapping for task {task_id}")),
                rid,
            )
        })?;
    let now = state.ops.clock.now();

    state
        .supervisor
        .cancel_task(task_id, reason.clone())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let updated = state
        .store
        .get_task(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid))?
        .record;

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "task.cancel".to_string(),
            target_tenant_id: Some(task_tenant.to_string()),
            target_resource: Some(format!("task:{task_id}")),
            reason,
            before_json: Some(serde_json::json!({ "status": stored.record.state.to_string() })),
            after_json: Some(serde_json::json!({ "status": updated.state.to_string() })),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminCancelTaskResponse {
        task_id: task_id.to_string(),
        tenant_id: task_tenant.to_string(),
        status: updated.state.to_string(),
    }))
}

/// `GET /v1/admin/providers`
pub async fn admin_list_providers(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<AdminProvidersResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let now = state.ops.clock.now();

    let stored_providers = state
        .store
        .list_providers(None)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let mut provider_ids: Vec<String> = stored_providers
        .iter()
        .map(|p| p.spec.provider_id.clone())
        .collect();
    for preset in orbit_core::builtin_provider_presets() {
        if !provider_ids.iter().any(|id| id == &preset.provider_id) {
            provider_ids.push(preset.provider_id);
        }
    }

    let gw = state.gateway.as_ref().ok_or_else(|| {
        ApiError::from_state(
            StateError::NotFound("LLM gateway is not configured".into()),
            rid,
        )
    })?;
    let statuses = gw
        .health_registry()
        .list_provider_admin_statuses(&provider_ids, now);

    let mut rows = Vec::with_capacity(statuses.len());
    for (snap, ov) in statuses {
        let meta = stored_providers
            .iter()
            .find(|p| p.spec.provider_id == snap.provider_id)
            .map(|p| p.spec.clone())
            .or_else(|| {
                orbit_core::builtin_provider_presets()
                    .into_iter()
                    .find(|p| p.provider_id == snap.provider_id)
            });
        let (display_name, protocol, enabled, builtin) = match meta {
            Some(spec) => (
                spec.display_name,
                format!("{:?}", spec.protocol),
                spec.enabled,
                spec.builtin,
            ),
            None => (snap.provider_id.clone(), "custom".to_string(), true, false),
        };
        let (manual_mode, manual_reason, manual_expires) = match ov {
            Some(o) => (
                o.mode.as_str().to_string(),
                o.reason,
                o.expires_at.map(fmt_ts),
            ),
            None => ("auto".to_string(), None, None),
        };
        rows.push(AdminProviderStatusDto {
            provider_id: snap.provider_id,
            display_name,
            protocol,
            enabled,
            builtin,
            circuit_state: snap.circuit_state,
            manual_override_mode: manual_mode,
            manual_override_reason: manual_reason,
            manual_override_expires_at: manual_expires,
            ewma_latency_ms: snap.ewma_latency_ms,
            error_rate: snap.error_rate,
            in_flight: snap.in_flight,
            cooldown_remaining_secs: snap.cooldown_remaining_secs,
            total_requests: snap.total_requests,
            total_failures: snap.total_failures,
            total_rate_limits: snap.total_rate_limits,
        });
    }

    Ok(Json(AdminProvidersResponse { providers: rows }))
}

/// `PUT /v1/admin/providers/{provider_id}/circuit`
pub async fn admin_set_provider_circuit(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(provider_id_raw): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AdminSetProviderCircuitRequest>,
) -> Result<Json<AdminProvidersResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let provider_id = provider_id_raw.trim().to_ascii_lowercase();
    validate_provider_id(&provider_id)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let mode = match req.mode.as_str() {
        "auto" => ProviderCircuitMode::Auto,
        "force_open" => ProviderCircuitMode::ForceOpen,
        "force_closed" => ProviderCircuitMode::ForceClosed,
        other => {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid circuit mode '{other}'"),
                }),
                rid,
            ));
        }
    };

    let now = state.ops.clock.now();
    let expires_at = req
        .ttl_secs
        .map(|s| now + Duration::seconds(s.min(86_400) as i64));
    let gw = state.gateway.as_ref().ok_or_else(|| {
        ApiError::from_state(
            StateError::NotFound("LLM gateway is not configured".into()),
            rid,
        )
    })?;
    let before = gw.health_registry().get_manual_override(&provider_id, now);
    let override_cfg = ProviderCircuitOverride {
        provider_id: provider_id.clone(),
        mode,
        reason: req.reason.or_else(|| Some(reason.clone())),
        expires_at,
        updated_at: now,
    };
    gw.health_registry()
        .set_manual_override(override_cfg.clone());

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "provider.circuit.override".to_string(),
            target_tenant_id: None,
            target_resource: Some(format!("provider:{provider_id}")),
            reason,
            before_json: serde_json::to_value(&before).ok(),
            after_json: serde_json::to_value(&override_cfg).ok(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let (snap, ov) = gw
        .health_registry()
        .list_provider_admin_statuses(std::slice::from_ref(&provider_id), now)
        .into_iter()
        .find(|(s, _)| s.provider_id == provider_id)
        .unwrap_or_else(|| {
            (
                gw.health_registry().snapshot_provider(&provider_id, now),
                None,
            )
        });

    let (manual_mode, manual_reason, manual_expires) = match ov {
        Some(o) => (
            o.mode.as_str().to_string(),
            o.reason,
            o.expires_at.map(fmt_ts),
        ),
        None => ("auto".to_string(), None, None),
    };

    Ok(Json(AdminProvidersResponse {
        providers: vec![AdminProviderStatusDto {
            provider_id: snap.provider_id.clone(),
            display_name: snap.provider_id,
            protocol: "runtime".to_string(),
            enabled: true,
            builtin: true,
            circuit_state: snap.circuit_state,
            manual_override_mode: manual_mode,
            manual_override_reason: manual_reason,
            manual_override_expires_at: manual_expires,
            ewma_latency_ms: snap.ewma_latency_ms,
            error_rate: snap.error_rate,
            in_flight: snap.in_flight,
            cooldown_remaining_secs: snap.cooldown_remaining_secs,
            total_requests: snap.total_requests,
            total_failures: snap.total_failures,
            total_rate_limits: snap.total_rate_limits,
        }],
    }))
}

fn pricing_to_dto(
    schedule: orbit_core::CreditPricingSchedule,
    overrides: &PlatformRateOverrides,
) -> AdminPricingResponse {
    AdminPricingResponse {
        credit_schedule: CreditMeteringScheduleDto {
            gateway_call_nano_usd: schedule.gateway_call_nano_usd,
            durable_step_nano_usd: schedule.durable_step_nano_usd,
            security_check_nano_usd: schedule.security_check_nano_usd,
            sandbox_exec_nano_usd: schedule.sandbox_exec_nano_usd,
            sandbox_vcpu_sec_nano_usd: schedule.sandbox_vcpu_sec_nano_usd,
            storage_gb_day_nano_usd: schedule.storage_gb_day_nano_usd,
        },
        model_pricing_overrides: overrides
            .model_pricing_overrides
            .iter()
            .map(|m| ModelPricingOverrideDto {
                provider_id: m.provider_id.clone(),
                model_id: m.model_id.clone(),
                input_nano_usd_per_token: m.input_nano_usd_per_token,
                output_nano_usd_per_token: m.output_nano_usd_per_token,
            })
            .collect(),
        updated_at: fmt_ts(overrides.updated_at),
    }
}

/// `GET /v1/admin/pricing`
pub async fn admin_get_pricing(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<AdminPricingResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let overrides = state
        .store
        .get_platform_rate_overrides(state.ops.clock.now())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let schedule = state.ops.credit_pricing_snapshot();
    Ok(Json(pricing_to_dto(schedule, &overrides)))
}

/// `PUT /v1/admin/pricing`
pub async fn admin_update_pricing(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<UpdateAdminPricingRequest>,
) -> Result<Json<AdminPricingResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();

    let before = state
        .store
        .get_platform_rate_overrides(now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let credit_schedule = match req.credit_schedule {
        Some(cs) => {
            let prev = before.credit_schedule.unwrap_or_default();
            Some(CreditMeteringScheduleOverride {
                gateway_call_nano_usd: cs.gateway_call_nano_usd.or(prev.gateway_call_nano_usd),
                durable_step_nano_usd: cs.durable_step_nano_usd.or(prev.durable_step_nano_usd),
                security_check_nano_usd: cs
                    .security_check_nano_usd
                    .or(prev.security_check_nano_usd),
                sandbox_exec_nano_usd: cs.sandbox_exec_nano_usd.or(prev.sandbox_exec_nano_usd),
                sandbox_vcpu_sec_nano_usd: cs
                    .sandbox_vcpu_sec_nano_usd
                    .or(prev.sandbox_vcpu_sec_nano_usd),
                storage_gb_day_nano_usd: cs
                    .storage_gb_day_nano_usd
                    .or(prev.storage_gb_day_nano_usd),
            })
        }
        None => before.credit_schedule,
    };

    let model_pricing_overrides = match req.model_pricing_overrides {
        Some(list) => list
            .into_iter()
            .map(|m| ModelPricingOverride {
                provider_id: m.provider_id,
                model_id: m.model_id,
                input_nano_usd_per_token: m.input_nano_usd_per_token,
                output_nano_usd_per_token: m.output_nano_usd_per_token,
            })
            .collect(),
        None => before.model_pricing_overrides.clone(),
    };

    let next = PlatformRateOverrides {
        credit_schedule,
        model_pricing_overrides,
        updated_at: now,
    };

    let saved = state
        .store
        .upsert_platform_rate_overrides(&next)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if let Some(gw) = &state.gateway {
        gw.update_model_pricing_overrides(&saved.model_pricing_overrides);
    }
    state.ops.apply_rate_overrides(saved.clone());
    let schedule = state.ops.credit_pricing_snapshot();

    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(&headers, &principal),
            actor_ip: extract_actor_ip(&headers),
            action: "platform.pricing.update".to_string(),
            target_tenant_id: None,
            target_resource: Some("platform_rate_overrides".to_string()),
            reason,
            before_json: serde_json::to_value(&before).ok(),
            after_json: serde_json::to_value(&saved).ok(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(pricing_to_dto(schedule, &saved)))
}

/// `GET /v1/admin/security/shield`
pub async fn admin_security_shield(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminSecurityShieldQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminSecurityShieldResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let report = state
        .store
        .list_admin_security_shield_events(&AdminSecurityShieldFilter {
            tenant_id: query.tenant_id,
            kind: query.kind,
            limit: query.limit.unwrap_or(100),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminSecurityShieldResponse {
        events: report
            .events
            .into_iter()
            .map(|e| AdminSecurityShieldEventDto {
                seq_id: e.seq_id,
                tenant_id: e.tenant_id,
                workflow_id: e.workflow_id,
                task_id: e.task_id,
                event_kind: e.event_kind,
                detail_json: e.detail_json,
                ts: fmt_ts(e.ts),
            })
            .collect(),
        totals_by_kind: report
            .totals_by_kind
            .into_iter()
            .map(|c| AdminSecurityShieldKindCountDto {
                event_kind: c.event_kind,
                count: c.count,
            })
            .collect(),
    }))
}

/// `GET /v1/admin/system/vitals`
pub async fn admin_system_vitals(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<AdminSystemVitalsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let (cpu_usage_pct, cpu_cores, memory_used_bytes, memory_total_bytes) = {
        let mut sys = state
            .ops
            .sysinfo_system
            .lock()
            .expect("sysinfo_system lock poisoned");
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        (
            sys.global_cpu_usage(),
            sys.cpus().len().max(1),
            sys.used_memory(),
            sys.total_memory().max(1),
        )
    };
    let memory_usage_pct = ((memory_used_bytes as f64 / memory_total_bytes as f64) * 100.0) as f32;

    let disks = sysinfo::Disks::new_with_refreshed_list();
    let (mut disk_total_bytes, mut disk_avail_bytes) = (0u64, 0u64);
    for d in disks.list() {
        disk_total_bytes = disk_total_bytes.saturating_add(d.total_space());
        disk_avail_bytes = disk_avail_bytes.saturating_add(d.available_space());
    }
    let disk_used_bytes = disk_total_bytes.saturating_sub(disk_avail_bytes);
    let disk_usage_pct = if disk_total_bytes > 0 {
        ((disk_used_bytes as f64 / disk_total_bytes as f64) * 100.0) as f32
    } else {
        0.0
    };

    let health = state.store.check_health(state.artifacts.as_ref()).await;
    let workers = state.store.list_workers().await.unwrap_or_default();
    let active_workers = workers.iter().filter(|w| w.status == "active").count();
    let oracle_watchdog_status =
        classify_vps_vitals(cpu_usage_pct, memory_usage_pct, disk_usage_pct);

    let maybe_signer = state.ops.receipt_signer.read().ok().and_then(|g| g.clone());
    let (signer_status, signer_active_kid, signer_trust_tier) = match maybe_signer {
        None => ("unconfigured".to_string(), None, None),
        Some(signer) => match signer.active_key().await {
            Ok(rec) => {
                let status = match rec.signer_trust_tier {
                    SignerTrustTier::LocalDev => "local_dev",
                    SignerTrustTier::IsolatedProcess | SignerTrustTier::ExternalKms => {
                        if rec.status == SigningKeyStatus::Active {
                            "healthy"
                        } else {
                            "degraded"
                        }
                    }
                };
                (
                    status.to_string(),
                    Some(rec.kid),
                    Some(rec.signer_trust_tier.as_str().to_string()),
                )
            }
            Err(_) => ("degraded".to_string(), None, None),
        },
    };
    let f1_f2 = state
        .store
        .get_admin_f1_f2_vitals_counts()
        .await
        .unwrap_or_default();

    Ok(Json(AdminSystemVitalsResponse {
        cpu_usage_pct,
        cpu_cores,
        memory_used_bytes,
        memory_total_bytes,
        memory_usage_pct,
        disk_used_bytes,
        disk_total_bytes,
        disk_usage_pct,
        os_name: sysinfo::System::name().unwrap_or_else(|| std::env::consts::OS.to_string()),
        arch: std::env::consts::ARCH.to_string(),
        process_uptime_secs: state.ops.started_at.elapsed().as_secs(),
        storage_backend: health.backend.unwrap_or_else(|| "sqlite".to_string()),
        active_workers,
        orbitd_version: env!("CARGO_PKG_VERSION").to_string(),
        oracle_watchdog_status: oracle_watchdog_status.as_str().to_string(),
        signer_status,
        signer_active_kid,
        signer_trust_tier,
        quarantined_tasks_count: f1_f2.quarantined_tasks_count,
        conflicted_tasks_count: f1_f2.conflicted_tasks_count,
        scheduled_worker_cards_count: f1_f2.scheduled_worker_cards_count,
    }))
}

fn webhook_delivery_to_dto(d: &PaymentWebhookDelivery) -> PaymentWebhookDeliveryDto {
    PaymentWebhookDeliveryDto {
        delivery_id: d.delivery_id.clone(),
        provider: d.provider.as_str().to_string(),
        event_type: d.event_type.clone(),
        external_payment_id: d.external_payment_id.clone(),
        external_ref: d.external_ref.clone(),
        tenant_id: d.tenant_id.clone(),
        currency: d.currency.clone(),
        amount_minor_units: d.amount_minor_units,
        computed_nano_usd: d.computed_nano_usd,
        signature_verified: d.signature_verified,
        status: d.status.as_str().to_string(),
        error_message: d.error_message.clone(),
        payload_sanitized_json: d.payload_sanitized_json.clone(),
        replay_count: d.replay_count,
        created_at: fmt_ts(d.created_at),
        last_replayed_at: d.last_replayed_at.map(fmt_ts),
    }
}

fn enterprise_lead_to_dto(l: &EnterpriseLead) -> EnterpriseLeadDto {
    EnterpriseLeadDto {
        lead_id: l.lead_id.clone(),
        company_name: l.company_name.clone(),
        contact_name: l.contact_name.clone(),
        email: l.email.clone(),
        deployment_model: l.deployment_model.as_str().to_string(),
        estimated_agents: l.estimated_agents,
        compliance_needs: l.compliance_needs.clone(),
        notes: l.notes.clone(),
        status: l.status.as_str().to_string(),
        assigned_tenant_id: l.assigned_tenant_id.clone(),
        created_at: fmt_ts(l.created_at),
        updated_at: fmt_ts(l.updated_at),
    }
}

fn enterprise_license_to_dto(r: &EnterpriseLicenseRecord) -> EnterpriseLicenseRecordDto {
    EnterpriseLicenseRecordDto {
        registry_id: r.registry_id.clone(),
        license_id: r.license_id.clone(),
        kid: r.kid.clone(),
        subject: r.subject.clone(),
        tier: r.tier.clone(),
        status: r.status.as_str().to_string(),
        issued_at: fmt_ts(r.issued_at),
        expires_at: fmt_ts(r.expires_at),
        grace_hours: r.grace_hours,
        max_tenants: r.max_tenants,
        max_concurrent_tasks: r.max_concurrent_tasks,
        features: r.features.clone(),
        deployment_binding: r.deployment_binding.clone(),
        max_orbit_version: r.max_orbit_version.clone(),
        ghcr_pull_token_issued: r.ghcr_pull_token_issued,
        eula_accepted_at: r.eula_accepted_at.map(fmt_ts),
        notes: r.notes.clone(),
        created_at: fmt_ts(r.created_at),
        updated_at: fmt_ts(r.updated_at),
    }
}

/// `POST /v1/public/enterprise-leads` — public lead intake (auth-exempt).
pub async fn public_submit_enterprise_lead(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PublicEnterpriseLeadRequest>,
) -> Result<(StatusCode, Json<PublicEnterpriseLeadResponse>), ApiError> {
    let rid = req_id(&headers);
    if req.website.as_deref().is_some_and(|w| !w.trim().is_empty()) {
        return Ok((
            StatusCode::ACCEPTED,
            Json(PublicEnterpriseLeadResponse {
                accepted: true,
                lead_id: None,
            }),
        ));
    }

    validate_enterprise_lead_submission(
        &req.company_name,
        &req.contact_name,
        &req.email,
        &req.compliance_needs,
        req.notes.as_deref(),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let deployment_model = EnterpriseDeploymentModel::parse(&req.deployment_model)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let lead = EnterpriseLead {
        lead_id: format!("lead_{}", Uuid::new_v4().simple()),
        company_name: req.company_name.trim().to_string(),
        contact_name: req.contact_name.trim().to_string(),
        email: req.email.trim().to_string(),
        deployment_model,
        estimated_agents: req.estimated_agents,
        compliance_needs: req
            .compliance_needs
            .iter()
            .map(|s| s.trim().to_string())
            .collect(),
        notes: req
            .notes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        status: EnterpriseLeadStatus::New,
        assigned_tenant_id: None,
        created_at: now,
        updated_at: now,
    };
    let saved = state
        .store
        .create_enterprise_lead(&lead)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((
        StatusCode::CREATED,
        Json(PublicEnterpriseLeadResponse {
            accepted: true,
            lead_id: Some(saved.lead_id),
        }),
    ))
}

/// `POST /v1/admin/webhooks/deliveries` — persist incoming Razorpay/Dodo webhook delivery outcome.
pub async fn admin_record_webhook_delivery(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RecordWebhookDeliveryRequest>,
) -> Result<(StatusCode, Json<PaymentWebhookDeliveryDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let provider = PaymentProvider::parse(&req.provider)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let status = WebhookDeliveryStatus::parse(&req.status)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = state.ops.clock.now();
    let delivery_id = req
        .delivery_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("whd_{}", Uuid::new_v4().simple()));

    let record = PaymentWebhookDelivery {
        delivery_id,
        provider,
        event_type: req.event_type,
        external_payment_id: req.external_payment_id,
        external_ref: req.external_ref,
        tenant_id: req.tenant_id,
        currency: req.currency,
        amount_minor_units: req.amount_minor_units,
        computed_nano_usd: req.computed_nano_usd,
        signature_verified: req.signature_verified,
        status,
        error_message: req.error_message,
        payload_sanitized_json: if req.payload_sanitized_json.is_null() {
            serde_json::json!({})
        } else {
            req.payload_sanitized_json
        },
        replay_count: 0,
        created_at: now,
        last_replayed_at: None,
    };

    let saved = state
        .store
        .record_payment_webhook_delivery(&record)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(webhook_delivery_to_dto(&saved))))
}

/// `GET /v1/admin/webhooks/deliveries`
pub async fn admin_list_webhook_deliveries(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<AdminWebhookDeliveriesQuery>,
) -> Result<Json<AdminWebhookDeliveriesResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let filter = AdminWebhookFilter {
        provider: query.provider,
        status: query.status,
        tenant_id: query.tenant_id,
        limit: query.limit.unwrap_or(50).clamp(1, 200),
        offset: query.offset.unwrap_or(0),
    };
    let (deliveries, total) = tokio::try_join!(
        state.store.list_payment_webhook_deliveries(&filter),
        state.store.count_payment_webhook_deliveries(&filter),
    )
    .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (filter.offset as u64).saturating_add(deliveries.len() as u64) < total;

    Ok(Json(AdminWebhookDeliveriesResponse {
        deliveries: deliveries.iter().map(webhook_delivery_to_dto).collect(),
        total,
        has_more,
    }))
}

/// `POST /v1/admin/webhooks/deliveries/{delivery_id}/replay`
pub async fn admin_replay_webhook_delivery(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(delivery_id): Path<String>,
) -> Result<Json<AdminWebhookReplayResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;

    let existing = state
        .store
        .get_payment_webhook_delivery(&delivery_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("webhook delivery '{delivery_id}' not found")),
                rid,
            )
        })?;

    let tenant_raw = existing
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if !existing.signature_verified || tenant_raw.is_none() || existing.computed_nano_usd <= 0 {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "WEBHOOK_SIGNATURE_UNVERIFIED",
                "Cannot replay a webhook delivery without verified signature, tenant_id, and positive computed_nano_usd",
                false,
                rid,
            ),
        });
    }

    let tenant_id = TenantId::new(tenant_raw.unwrap_or_default())
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = state.ops.clock.now();

    let topup_res = state
        .store
        .credit_tenant_balance_idempotent(
            &tenant_id,
            CreditLedgerKind::TopUp,
            existing.computed_nano_usd,
            Some(&existing.external_ref),
            &format!("Admin webhook replay: {}", existing.external_ref),
            Some(true),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let credited_now = !topup_res.idempotent_replay;
    if credited_now && existing.amount_minor_units > 0 {
        let _ = state
            .store
            .issue_or_get_billing_invoice(orbit_state::IssueInvoiceParams {
                invoice_id: Uuid::new_v4().to_string(),
                tenant_id: tenant_id.clone(),
                external_ref: existing.external_ref.clone(),
                provider: existing.provider,
                external_payment_id: existing.external_payment_id.clone(),
                currency: existing.currency.clone(),
                amount_minor_units: existing.amount_minor_units,
                credited_nano_usd: existing.computed_nano_usd,
                line_description: "ORBIT Cloud Prepaid Execution Credits Top-Up".to_string(),
                now,
            })
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }
    let new_status = if topup_res.idempotent_replay {
        WebhookDeliveryStatus::Duplicate
    } else {
        WebhookDeliveryStatus::Credited
    };

    let updated = state
        .store
        .update_payment_webhook_replay_result(&delivery_id, new_status, None, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let _ = append_admin_audit(
        &state,
        &principal,
        &headers,
        "webhook.replay",
        Some(tenant_id.as_str()),
        Some(&delivery_id),
        &reason,
        Some(serde_json::json!({
            "status": existing.status.as_str(),
            "replay_count": existing.replay_count,
        })),
        Some(serde_json::json!({
            "status": updated.status.as_str(),
            "replay_count": updated.replay_count,
            "credited_now": credited_now,
            "new_balance_nano_usd": topup_res.account.balance_nano_usd,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminWebhookReplayResponse {
        delivery: webhook_delivery_to_dto(&updated),
        credited_now,
        new_balance_nano_usd: topup_res.account.balance_nano_usd,
    }))
}

/// `GET /v1/admin/enterprise/leads`
pub async fn admin_list_enterprise_leads(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<AdminEnterpriseLeadsQuery>,
) -> Result<Json<AdminEnterpriseLeadsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let leads = state
        .store
        .list_enterprise_leads(&AdminLeadFilter {
            status: query.status,
            search: query.search,
            limit: query.limit.unwrap_or(50).clamp(1, 200),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminEnterpriseLeadsResponse {
        leads: leads.iter().map(enterprise_lead_to_dto).collect(),
    }))
}

/// `PATCH /v1/admin/enterprise/leads/{lead_id}`
pub async fn admin_update_enterprise_lead(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(lead_id): Path<String>,
    Json(req): Json<AdminUpdateEnterpriseLeadRequest>,
) -> Result<Json<EnterpriseLeadDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;

    let existing = state
        .store
        .get_enterprise_lead(&lead_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("enterprise lead '{lead_id}' not found")),
                rid,
            )
        })?;

    let status = req
        .status
        .as_deref()
        .map(EnterpriseLeadStatus::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let updated = state
        .store
        .update_enterprise_lead(
            &lead_id,
            &UpdateEnterpriseLeadParams {
                status,
                assigned_tenant_id: req.assigned_tenant_id,
                notes: req.notes,
                updated_at: now,
            },
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let _ = append_admin_audit(
        &state,
        &principal,
        &headers,
        "enterprise.lead.update",
        updated.assigned_tenant_id.as_deref(),
        Some(&lead_id),
        &reason,
        Some(serde_json::json!({
            "status": existing.status.as_str(),
            "assigned_tenant_id": existing.assigned_tenant_id,
        })),
        Some(serde_json::json!({
            "status": updated.status.as_str(),
            "assigned_tenant_id": updated.assigned_tenant_id,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(enterprise_lead_to_dto(&updated)))
}

/// `GET /v1/admin/enterprise/licenses`
pub async fn admin_list_enterprise_licenses(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<AdminEnterpriseLicensesQuery>,
) -> Result<Json<AdminEnterpriseLicensesResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let now = state.ops.clock.now();
    let licenses = state
        .store
        .list_enterprise_license_records(&AdminLicenseFilter {
            status: query.status,
            expiring_within_days: query.expiring_within_days,
            now,
            limit: query.limit.unwrap_or(50).clamp(1, 200),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminEnterpriseLicensesResponse {
        licenses: licenses.iter().map(enterprise_license_to_dto).collect(),
    }))
}

/// `POST /v1/admin/enterprise/licenses`
pub async fn admin_create_enterprise_license(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<AdminCreateEnterpriseLicenseRequest>,
) -> Result<(StatusCode, Json<AdminCreateEnterpriseLicenseResponse>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;

    let cmds = build_offline_keygen_commands(&LicenseCommandSpec {
        kid: req.kid.clone(),
        subject: req.subject.clone(),
        tier: req.tier.clone(),
        days: req.days,
        grace_hours: req.grace_hours,
        max_tenants: req.max_tenants,
        max_concurrent_tasks: req.max_concurrent_tasks,
        features: req.features.clone(),
        deployment_binding: req.deployment_binding.clone(),
        max_orbit_version: req.max_orbit_version.clone(),
    })
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let license_id = req
        .license_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("lic_{}", Uuid::new_v4().simple()));

    let record = EnterpriseLicenseRecord {
        registry_id: format!("reg_{}", Uuid::new_v4().simple()),
        license_id,
        kid: req.kid.trim().to_string(),
        subject: req.subject.trim().to_string(),
        tier: req.tier.trim().to_ascii_lowercase(),
        status: EnterpriseLicenseStatus::Active,
        issued_at: now,
        expires_at: now + Duration::days(i64::from(req.days)),
        grace_hours: req.grace_hours,
        max_tenants: req.max_tenants,
        max_concurrent_tasks: req.max_concurrent_tasks,
        features: req.features,
        deployment_binding: req.deployment_binding,
        max_orbit_version: req.max_orbit_version,
        ghcr_pull_token_issued: req.ghcr_pull_token_issued,
        eula_accepted_at: None,
        notes: req.notes,
        created_at: now,
        updated_at: now,
    };

    let saved = state
        .store
        .create_enterprise_license_record(&record)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let _ = append_admin_audit(
        &state,
        &principal,
        &headers,
        "enterprise.license.create",
        None,
        Some(&saved.license_id),
        &reason,
        None,
        Some(serde_json::json!({
            "registry_id": saved.registry_id,
            "license_id": saved.license_id,
            "kid": saved.kid,
            "subject": saved.subject,
            "tier": saved.tier,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((
        StatusCode::CREATED,
        Json(AdminCreateEnterpriseLicenseResponse {
            license: enterprise_license_to_dto(&saved),
            commands: OfflineKeygenCommandsDto {
                powershell: cmds.powershell,
                bash: cmds.bash,
            },
        }),
    ))
}

/// `PATCH /v1/admin/enterprise/licenses/{registry_id}`
pub async fn admin_update_enterprise_license(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(registry_id): Path<String>,
    Json(req): Json<AdminUpdateEnterpriseLicenseRequest>,
) -> Result<Json<EnterpriseLicenseRecordDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;

    let existing = state
        .store
        .get_enterprise_license_record(&registry_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("enterprise license '{registry_id}' not found")),
                rid,
            )
        })?;

    let status = req
        .status
        .as_deref()
        .map(EnterpriseLicenseStatus::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let eula_accepted_at = match req.eula_accepted {
        Some(true) => Some(now),
        _ => None,
    };

    let updated = state
        .store
        .update_enterprise_license_record(
            &registry_id,
            &UpdateEnterpriseLicenseParams {
                status,
                ghcr_pull_token_issued: req.ghcr_pull_token_issued,
                eula_accepted_at,
                notes: req.notes,
                updated_at: now,
            },
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let _ = append_admin_audit(
        &state,
        &principal,
        &headers,
        "enterprise.license.update",
        None,
        Some(&updated.license_id),
        &reason,
        Some(serde_json::json!({
            "status": existing.status.as_str(),
            "ghcr_pull_token_issued": existing.ghcr_pull_token_issued,
        })),
        Some(serde_json::json!({
            "status": updated.status.as_str(),
            "ghcr_pull_token_issued": updated.ghcr_pull_token_issued,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(enterprise_license_to_dto(&updated)))
}

/// `POST /v1/admin/enterprise/licenses/command-preview` — read-only offline CLI command builder.
pub async fn admin_preview_license_commands(
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<AdminLicenseCommandPreviewRequest>,
) -> Result<Json<OfflineKeygenCommandsDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let cmds = build_offline_keygen_commands(&LicenseCommandSpec {
        kid: req.kid,
        subject: req.subject,
        tier: req.tier,
        days: req.days,
        grace_hours: req.grace_hours,
        max_tenants: req.max_tenants,
        max_concurrent_tasks: req.max_concurrent_tasks,
        features: req.features,
        deployment_binding: req.deployment_binding,
        max_orbit_version: req.max_orbit_version,
    })
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    Ok(Json(OfflineKeygenCommandsDto {
        powershell: cmds.powershell,
        bash: cmds.bash,
    }))
}

#[allow(clippy::too_many_arguments)]
async fn append_admin_audit(
    state: &AppState,
    principal: &AuthPrincipal,
    headers: &HeaderMap,
    action: &str,
    target_tenant_id: Option<&str>,
    target_resource: Option<&str>,
    reason: &str,
    before_json: Option<serde_json::Value>,
    after_json: Option<serde_json::Value>,
    now: OffsetDateTime,
) -> Result<AdminAuditEntry, StateError> {
    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_admin_actor(headers, principal),
            actor_ip: extract_actor_ip(headers),
            action: action.to_string(),
            target_tenant_id: target_tenant_id.map(ToString::to_string),
            target_resource: target_resource.map(ToString::to_string),
            reason: reason.to_string(),
            before_json,
            after_json,
            now,
        })
        .await
}

fn checkout_order_to_dto(o: orbit_core::CheckoutOrderRecord) -> CheckoutOrderDto {
    CheckoutOrderDto {
        order_id: o.order_id,
        tenant_id: o.tenant_id.to_string(),
        provider: o.provider.as_str().to_string(),
        pack_id: o.pack_id,
        currency: o.currency,
        amount_minor_units: o.amount_minor_units,
        expected_nano_usd: o.expected_nano_usd,
        status: o.status.as_str().to_string(),
        external_payment_id: o.external_payment_id,
        created_at: fmt_ts(o.created_at),
        updated_at: fmt_ts(o.updated_at),
    }
}

/// `POST /v1/admin/billing/orders` — persists a server-created Razorpay/Dodo checkout order.
pub async fn admin_create_billing_order(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateCheckoutOrderRequest>,
) -> Result<(StatusCode, Json<CheckoutOrderDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let tenant_id = TenantId::new(req.tenant_id.trim())
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let provider = PaymentProvider::parse(&req.provider)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if req.order_id.trim().is_empty() || req.amount_minor_units <= 0 || req.expected_nano_usd <= 0 {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "order_id, amount_minor_units, and expected_nano_usd must be valid"
                    .to_string(),
            }),
            rid,
        ));
    }
    let now = state.ops.clock.now();
    let order = orbit_core::CheckoutOrderRecord {
        order_id: req.order_id.trim().to_string(),
        tenant_id,
        provider,
        pack_id: req.pack_id.trim().to_string(),
        currency: req.currency.trim().to_ascii_uppercase(),
        amount_minor_units: req.amount_minor_units,
        expected_nano_usd: req.expected_nano_usd,
        status: orbit_core::CheckoutOrderStatus::Created,
        external_payment_id: None,
        created_at: now,
        updated_at: now,
    };
    let saved = state
        .store
        .create_checkout_order(&order)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(checkout_order_to_dto(saved))))
}

/// `GET /v1/admin/billing/orders/{order_id}` — fetches server-stored checkout order.
pub async fn admin_get_billing_order(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(order_id): Path<String>,
) -> Result<Json<CheckoutOrderDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let order = state
        .store
        .get_checkout_order(&order_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("checkout order '{order_id}' not found")),
                rid,
            )
        })?;
    Ok(Json(checkout_order_to_dto(order)))
}

/// `PATCH /v1/admin/billing/orders/{order_id}` — updates checkout order status.
pub async fn admin_update_billing_order(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(order_id): Path<String>,
    Json(req): Json<UpdateCheckoutOrderRequest>,
) -> Result<Json<CheckoutOrderDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let status = orbit_core::CheckoutOrderStatus::parse(&req.status)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = state.ops.clock.now();
    let updated = state
        .store
        .update_checkout_order_status(&order_id, status, req.external_payment_id.as_deref(), now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(checkout_order_to_dto(updated)))
}

/// `POST /v1/admin/billing/invoices/issue` — idempotently issues a CGST Rule 46 sequential invoice.
pub async fn admin_issue_billing_invoice(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<IssueBillingInvoiceRequest>,
) -> Result<Json<IssueBillingInvoiceResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let tenant_id = TenantId::new(req.tenant_id.trim())
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let provider = PaymentProvider::parse(&req.provider)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if req.external_ref.trim().is_empty() || req.external_payment_id.trim().is_empty() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "external_ref and external_payment_id must be non-empty".to_string(),
            }),
            rid,
        ));
    }
    let now = state.ops.clock.now();
    let (inv, created_now) = state
        .store
        .issue_or_get_billing_invoice(orbit_state::IssueInvoiceParams {
            invoice_id: Uuid::new_v4().to_string(),
            tenant_id,
            external_ref: req.external_ref.trim().to_string(),
            provider,
            external_payment_id: req.external_payment_id.trim().to_string(),
            currency: req.currency.trim().to_ascii_uppercase(),
            amount_minor_units: req.amount_minor_units,
            credited_nano_usd: req.credited_nano_usd,
            line_description: req
                .line_description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("ORBIT Cloud Prepaid Execution Credits Top-Up")
                .to_string(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(IssueBillingInvoiceResponse {
        created_now,
        invoice: crate::handlers::cloud::billing_invoice_to_dto(inv),
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminBillingInvoicesQuery {
    #[serde(default)]
    pub fy_code: Option<String>,
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /v1/admin/billing/invoices` — cross-tenant sequential invoice ledger for Admin Treasury.
pub async fn admin_list_billing_invoices(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<AdminBillingInvoicesQuery>,
) -> Result<Json<ListBillingInvoicesResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let tenant_id = match q
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            Some(TenantId::new(raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?)
        }
        None => None,
    };

    let rows = state
        .store
        .list_admin_billing_invoices(
            q.fy_code.as_deref(),
            tenant_id.as_ref(),
            q.limit.unwrap_or(100),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ListBillingInvoicesResponse {
        invoices: rows
            .into_iter()
            .map(crate::handlers::cloud::billing_invoice_to_dto)
            .collect(),
    }))
}

/// `POST /v1/admin/alerts/low-balance/claim` — atomically claims due low-balance/exhausted alerts.
pub async fn admin_claim_low_balance_alerts(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<ClaimLowBalanceAlertsRequest>,
) -> Result<Json<ClaimLowBalanceAlertsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let threshold = req
        .threshold_nano_usd
        .unwrap_or(orbit_core::LOW_BALANCE_WARNING_THRESHOLD_NANO_USD)
        .max(1);
    let limit = req.limit.unwrap_or(50).clamp(1, 200);
    let now = state.ops.clock.now();

    let claimed = state
        .store
        .claim_due_low_balance_alerts(threshold, limit, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ClaimLowBalanceAlertsResponse {
        alerts: claimed
            .into_iter()
            .map(|c| LowBalanceAlertCandidateDto {
                tenant_id: c.tenant_id.to_string(),
                alert_kind: c.alert_kind.as_str().to_string(),
                balance_nano_usd: c.balance_nano_usd,
                threshold_nano_usd: c.threshold_nano_usd,
                workspace_name: c.workspace_name,
                recipient_email: c.recipient_email,
            })
            .collect(),
    }))
}

/// `POST /v1/admin/team/invites/accept` — accepts a team invite token on behalf of an authenticated user.
pub async fn admin_accept_tenant_invite(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<AcceptTenantInviteRequest>,
) -> Result<Json<AcceptTenantInviteResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let hash = orbit_core::hash_invite_token(&req.invite_token);
    let now = state.ops.clock.now();
    let member = state
        .store
        .accept_tenant_invite_by_token_hash(&hash, &req.accepting_email, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AcceptTenantInviteResponse {
        tenant_id: member.tenant_id.to_string(),
        role: format!("{:?}", member.role).to_ascii_lowercase(),
        member: crate::handlers::cloud::tenant_member_to_dto(member),
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminMembershipsQuery {
    pub email: String,
}

/// `GET /v1/admin/team/memberships?email=...` — lists active workspace memberships for a user email.
pub async fn admin_list_user_memberships(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<AdminMembershipsQuery>,
) -> Result<Json<ListUserMembershipsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;

    let rows = state
        .store
        .list_memberships_for_email(&q.email)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ListUserMembershipsResponse {
        memberships: rows
            .into_iter()
            .map(crate::handlers::cloud::tenant_member_to_dto)
            .collect(),
    }))
}

/// `GET /v1/public/status` — unauthenticated sanitized kernel & provider status projection.
pub async fn public_status(State(state): State<AppState>) -> Json<PublicStatusResponse> {
    let now = state.ops.clock.now();
    let storage = state.store.check_health(state.artifacts.as_ref()).await;
    let storage_healthy = storage.status != "unhealthy";
    let drain_mode = state
        .ops
        .kill_switches
        .read()
        .map(|ks| ks.global_drain_mode)
        .unwrap_or(false)
        || state.draining.load(std::sync::atomic::Ordering::SeqCst);

    let provider_ids: Vec<String> = orbit_core::builtin_provider_presets()
        .into_iter()
        .map(|p| p.provider_id)
        .collect();
    let snaps = state
        .gateway
        .as_ref()
        .map(|g| {
            g.health_registry()
                .list_provider_admin_statuses(&provider_ids, now)
        })
        .unwrap_or_default();
    let providers_total = snaps.len() as u32;
    let providers_degraded = snaps
        .iter()
        .filter(|(s, _)| s.circuit_state != "closed")
        .count() as u32;
    let providers_healthy = providers_total.saturating_sub(providers_degraded);

    let status = if drain_mode {
        "maintenance"
    } else if !storage_healthy || (providers_total > 0 && providers_healthy == 0) {
        "degraded"
    } else {
        "operational"
    };

    Json(PublicStatusResponse {
        status: status.to_string(),
        drain_mode,
        storage_healthy,
        uptime_secs: state.ops.started_at.elapsed().as_secs(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        providers_healthy,
        providers_degraded,
        providers_total,
        checked_at: fmt_ts(now),
    })
}

fn trust_tier_rank(raw: &str) -> u8 {
    match raw {
        "quarantined" => 4,
        "scheduled" => 3,
        "assisted" => 2,
        "manual" => 1,
        _ => 0,
    }
}

fn admin_worker_card_to_dto(c: AdminWorkerCardSummary) -> AdminWorkerCardSummaryDto {
    let highest_trust_tier = c
        .trust_tiers
        .values()
        .max_by_key(|v| trust_tier_rank(v.as_str()))
        .cloned()
        .unwrap_or_else(|| TrustTier::Manual.as_str().to_string());
    AdminWorkerCardSummaryDto {
        card_id: c.card_id.to_string(),
        tenant_id: c.tenant_id.to_string(),
        slug: c.slug,
        version_seq: c.version_seq,
        card_digest: c.card_digest.as_str().to_string(),
        model_pin: c.model_pin,
        status: c.status,
        schedule_eligible: c.schedule_eligible,
        highest_trust_tier,
        trust_tiers: c.trust_tiers,
        created_at: fmt_ts(c.created_at),
    }
}

/// `POST /v1/admin/tenants/{tenant_id}/break-glass` — audits start/end of a
/// bounded (max 15 min) read-only break-glass impersonation session.
pub async fn admin_break_glass(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_raw): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AdminBreakGlassRequest>,
) -> Result<Json<AdminBreakGlassResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let tenant_id =
        TenantId::new(tenant_id_raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let action = req.action.trim().to_ascii_lowercase();
    let (audit_action, ttl_minutes) = match action.as_str() {
        "start" => {
            let ttl = req.ttl_minutes.unwrap_or(15).clamp(1, 15);
            ("break_glass_start", Some(ttl))
        }
        "end" => ("break_glass_end", None),
        other => {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid break-glass action '{other}' (expected start|end)"),
                }),
                rid,
            ));
        }
    };

    state
        .store
        .get_tenant(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("tenant {tenant_id}")), rid)
        })?;

    let now = state.ops.clock.now();
    let expires_at = ttl_minutes.map(|m| fmt_ts(now + Duration::minutes(i64::from(m))));
    let actor = resolve_admin_actor(&headers, &principal);

    append_admin_audit(
        &state,
        &principal,
        &headers,
        audit_action,
        Some(tenant_id.as_str()),
        Some("break_glass"),
        &reason,
        None,
        Some(serde_json::json!({
            "action": action,
            "expires_at": expires_at,
            "read_only": true,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminBreakGlassResponse {
        tenant_id: tenant_id.to_string(),
        action,
        actor,
        expires_at,
    }))
}

/// `GET /v1/admin/worker-cards` — cross-tenant Worker Card overview for super-admin triage.
pub async fn admin_list_worker_cards(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminWorkerCardsQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminWorkerCardsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    if let Some(ref tier) = query.trust_tier {
        TrustTier::parse(tier).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }
    let rows = state
        .store
        .list_admin_worker_cards(&AdminWorkerCardsFilter {
            tenant_id: query.tenant_id,
            status: query.status,
            trust_tier: query.trust_tier,
            limit: query.limit.unwrap_or(100).clamp(1, 200),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(AdminWorkerCardsResponse {
        worker_cards: rows.into_iter().map(admin_worker_card_to_dto).collect(),
    }))
}

/// `POST /v1/admin/worker-cards/{card_id}/quarantine` — emergency cross-tenant
/// force-quarantine of all trust tiers for a Worker Card digest with evidence reset.
pub async fn admin_quarantine_worker_card(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(raw_card_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AdminQuarantineWorkerCardResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let uuid = Uuid::parse_str(raw_card_id.trim()).map_err(|e| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: format!("invalid card_id UUID '{raw_card_id}': {e}"),
            }),
            rid,
        )
    })?;
    let card_id = WorkerCardId::from_uuid(uuid);
    let now = state.ops.clock.now();
    let actor = resolve_admin_actor(&headers, &principal);

    let (card, quarantined_risk_classes) = state
        .store
        .force_quarantine_worker_card(card_id, &actor, &reason, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("worker card {card_id}")), rid)
        })?;

    append_admin_audit(
        &state,
        &principal,
        &headers,
        "worker_card.force_quarantine",
        Some(card.tenant_id.as_str()),
        Some(&format!("worker_card:{card_id}")),
        &reason,
        None,
        Some(serde_json::json!({
            "card_id": card_id.to_string(),
            "card_digest": card.card_digest.as_str(),
            "quarantined_risk_classes": quarantined_risk_classes,
            "evidence_window_reset_at": fmt_ts(now),
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminQuarantineWorkerCardResponse {
        card: admin_worker_card_to_dto(card),
        quarantined_risk_classes,
    }))
}
