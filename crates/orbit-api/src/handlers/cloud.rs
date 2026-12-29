use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use orbit_core::{
    authorize_action, decrypt_tenant_secret, decrypt_tenant_secret_v2, encrypt_tenant_secret,
    encrypt_tenant_secret_v2, mask_secret_hint, validate_key_display_name, validate_project_slug,
    validate_provider_id, AuthAction, AuthPrincipal, CoreError, CreditLedgerKind, EventKind,
    ProjectRecord, ProjectRoutingMode, ProjectStatus, Role, TenantGuardrailPolicy, TenantId,
    DEFAULT_TENANT_ID,
};
use orbit_protocol::{
    ApiKeyDto, ClearProjectMemoryResponse, CreateNamedProviderKeyRequest, CreateProjectRequest,
    CreditLedgerEntryDto, DashboardIncidentDto, DashboardKpisDto, DashboardLedgerRowDto,
    DashboardProjectSummaryDto, DashboardTimeseriesBucketDto, DeleteNamedProviderKeyResponse,
    DeleteProjectMemoryKeyResponse, DeleteProjectResponse, DeleteTenantProviderKeyResponse,
    ListProjectLogsResponse, ListProjectsResponse, ListTenantProviderKeysResponse,
    MeterStorageRequest, MeterStorageResponse, ModelBillBreakdownDto, OrbitApiKeyStatDto,
    OrbitDeductionBreakdownDto, ProjectDto, ProjectLogEntryDto, ProjectMemoryEntryDto,
    ProjectMemoryListResponse, ProviderKeyStatDto, RenameApiKeyRequest, ReorderProviderKeysRequest,
    RevealApiKeyResponse, RotateApiKeyRequest, TenantCreditsResponse, TenantDashboardResponse,
    TenantGuardrailsResponse, TenantProviderKeyMetaDto, TopupTenantCreditsRequest,
    TopupTenantCreditsResponse, UpdateNamedProviderKeyRequest, UpdateProjectRequest,
    UpdateTenantGuardrailsRequest, UpsertProjectMemoryRequest, UpsertTenantProviderKeyRequest,
    VerifyProviderKeyResponse,
};
use orbit_state::{
    CreateNamedProviderKeyParams, CreateProjectParams, CreditLedgerEntry, StateError,
    StoredProviderKeyMeta, UpdateNamedProviderKeyParams, UpdateProjectParams,
};
use time::Duration;
use uuid::Uuid;

use super::*;

fn fmt_ts(ts: time::OffsetDateTime) -> String {
    ts.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| ts.to_string())
}

fn provider_meta_to_dto(m: StoredProviderKeyMeta) -> TenantProviderKeyMetaDto {
    TenantProviderKeyMetaDto {
        key_id: m.key_id,
        name: m.name,
        provider: m.provider,
        key_hint: m.key_hint,
        key_version: m.key_version,
        priority_rank: m.priority_rank,
        enabled: m.enabled,
        role_tags: m.role_tags,
        starting_balance_nano_usd: m.starting_balance_nano_usd,
        provider_reported_remaining_nano_usd: m.provider_reported_remaining_nano_usd,
        last_health_status: m.last_health_status,
        last_health_http_status: m.last_health_http_status,
        last_health_message: m.last_health_message,
        last_health_checked_at: m.last_health_checked_at.map(fmt_ts),
        created_at: fmt_ts(m.created_at),
        updated_at: fmt_ts(m.updated_at),
    }
}

fn usd_opt_to_nano(val: Option<f64>, rid: Option<Uuid>) -> Result<Option<i64>, ApiError> {
    match val {
        None => Ok(None),
        Some(v) => {
            if !v.is_finite() || v < 0.0 || v > 1_000_000.0 {
                return Err(ApiError::from_state(
                    StateError::Core(CoreError::InvalidInput {
                        reason: "starting_balance_usd must be between 0 and 1,000,000".to_string(),
                    }),
                    rid,
                ));
            }
            Ok(Some((v * 1_000_000_000.0).round() as i64))
        }
    }
}

fn project_to_dto(p: ProjectRecord) -> ProjectDto {
    ProjectDto {
        project_id: p.project_id,
        tenant_id: p.tenant_id.to_string(),
        slug: p.slug,
        name: p.name,
        description: p.description,
        daily_budget_nano_usd: p.daily_budget_nano_usd,
        daily_spent_nano_usd: p.daily_spent_nano_usd,
        budget_day_utc: p.budget_day_utc,
        protection_enabled: p.protection_enabled,
        pii_preset_override: p.pii_preset_override,
        routing_mode: p.routing_mode.as_str().to_string(),
        pinned_provider_key_ids: p.pinned_provider_key_ids,
        default_model: p.default_model,
        routing_config: p
            .routing_config_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok()),
        routing_config_json: p.routing_config_json,
        status: p.status.as_str().to_string(),
        created_at: fmt_ts(p.created_at),
        updated_at: fmt_ts(p.updated_at),
    }
}

fn authorize_tenant_scope(
    principal: &AuthPrincipal,
    raw_tenant_id: &str,
    action: AuthAction,
    rid: Option<Uuid>,
) -> Result<TenantId, ApiError> {
    let target =
        TenantId::new(raw_tenant_id).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if principal.tenant_id.as_str() == DEFAULT_TENANT_ID && principal.roles.contains(&Role::Admin) {
        return Ok(target);
    }
    authorize_action(principal, &target, action)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    Ok(target)
}

fn reject_project_locked_key(
    principal: &AuthPrincipal,
    operation: &str,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    if principal.auth_method != orbit_core::AuthMethod::ApiKey {
        return Ok(());
    }
    if let Some(ref locked) = principal.project_id {
        let locked_trimmed = locked.as_str().trim();
        if !locked_trimmed.is_empty() {
            return Err(ApiError {
                status: StatusCode::FORBIDDEN,
                body: ApiErrorResponse::new(
                    "PROJECT_SCOPE_MISMATCH",
                    format!(
                        "Project-locked API key (scoped to '{}') cannot perform workspace-level operation: {}",
                        locked_trimmed, operation
                    ),
                    false,
                    rid,
                ),
            });
        }
    }
    Ok(())
}

fn authorize_project_scope(
    principal: &AuthPrincipal,
    project: &ProjectRecord,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    if let Some(ref locked) = principal.project_id {
        let locked_trimmed = locked.as_str().trim();
        if !locked_trimmed.is_empty()
            && locked_trimmed != project.project_id
            && locked_trimmed != project.slug
        {
            return Err(ApiError {
                status: StatusCode::FORBIDDEN,
                body: ApiErrorResponse::new(
                    "PROJECT_SCOPE_MISMATCH",
                    format!(
                        "API key is scoped to project '{}' and cannot access project '{}'",
                        locked_trimmed, project.slug
                    ),
                    false,
                    rid,
                ),
            });
        }
    }
    Ok(())
}

fn ledger_entry_to_dto(e: CreditLedgerEntry) -> CreditLedgerEntryDto {
    CreditLedgerEntryDto {
        entry_id: e.entry_id.to_string(),
        kind: e.kind.as_str().to_string(),
        amount_nano_usd: e.amount_nano_usd,
        balance_after_nano_usd: e.balance_after_nano_usd,
        external_ref: e.external_ref,
        description: e.description,
        created_at: fmt_ts(e.created_at),
    }
}

fn guardrails_to_dto(p: TenantGuardrailPolicy) -> TenantGuardrailsResponse {
    TenantGuardrailsResponse {
        tenant_id: p.tenant_id.to_string(),
        pii_mode: p.pii_mode,
        pii_preset: p.pii_preset,
        daily_spend_cap_nano_usd: p.daily_spend_cap_nano_usd,
        enforce_loop_healing: p.enforce_loop_healing,
        enforce_disclosed_tool_surface: p.enforce_disclosed_tool_surface,
        updated_at: fmt_ts(p.updated_at),
    }
}

/// `PUT /v1/tenant/provider-keys/{provider}`
pub async fn upsert_tenant_provider_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UpsertTenantProviderKeyRequest>,
) -> Result<Json<TenantProviderKeyMetaDto>, ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(&principal, "PUT /v1/tenant/provider-keys/{provider}", rid)?;
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let provider_norm = provider.trim().to_ascii_lowercase();
    validate_provider_id(&provider_norm)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    if req.api_key.trim().is_empty() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "api_key must not be empty".to_string(),
            }),
            rid,
        ));
    }

    let master_key = state
        .ops
        .vault_master_key
        .read()
        .expect("vault_master_key lock poisoned")
        .ok_or_else(|| {
            ApiError::from_state(StateError::Core(CoreError::VaultMasterKeyMissing), rid)
        })?;

    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| {
        ApiError::from_state(
            StateError::InvalidState(format!("CSPRNG nonce failure: {e}")),
            rid,
        )
    })?;

    let ciphertext = encrypt_tenant_secret(
        &master_key,
        &nonce,
        &principal.tenant_id,
        &provider_norm,
        req.api_key.trim(),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let hint = mask_secret_hint(req.api_key.trim());
    let nonce_b64 = URL_SAFE_NO_PAD.encode(nonce);
    let ct_b64 = URL_SAFE_NO_PAD.encode(&ciphertext);
    let now = state.ops.clock.now();

    let saved = state
        .store
        .upsert_tenant_provider_key(
            &principal.tenant_id,
            &provider_norm,
            &hint,
            &nonce_b64,
            &ct_b64,
            1,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    super::record_system_tenant_event(
        &state,
        &principal.tenant_id,
        EventKind::TenantProviderKeyUpserted,
        serde_json::json!({
            "tenant_id": principal.tenant_id.as_str(),
            "provider": provider_norm,
            "key_hint": hint,
            "actor": principal.subject,
        }),
        now,
    )
    .await;

    Ok(Json(provider_meta_to_dto(saved)))
}

/// `GET /v1/tenant/provider-keys`
pub async fn list_tenant_provider_keys(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListTenantProviderKeysResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let keys = state
        .store
        .list_tenant_provider_keys(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ListTenantProviderKeysResponse {
        keys: keys.into_iter().map(provider_meta_to_dto).collect(),
    }))
}

/// `DELETE /v1/tenant/provider-keys/{provider}`
pub async fn delete_tenant_provider_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Result<Json<DeleteTenantProviderKeyResponse>, ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(
        &principal,
        "DELETE /v1/tenant/provider-keys/{provider}",
        rid,
    )?;
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let provider_norm = provider.trim().to_ascii_lowercase();
    validate_provider_id(&provider_norm)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let deleted = state
        .store
        .delete_tenant_provider_key(&principal.tenant_id, &provider_norm)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if deleted {
        super::record_system_tenant_event(
            &state,
            &principal.tenant_id,
            EventKind::TenantProviderKeyDeleted,
            serde_json::json!({
                "tenant_id": principal.tenant_id.as_str(),
                "provider": provider_norm,
                "actor": principal.subject,
            }),
            state.ops.clock.now(),
        )
        .await;
    }

    Ok(Json(DeleteTenantProviderKeyResponse {
        provider: provider_norm,
        deleted,
    }))
}

/// `GET /v1/tenant/credits`
pub async fn get_tenant_credits(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<TenantCreditsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let default_enforced = state
        .ops
        .cloud_credits_enabled
        .load(std::sync::atomic::Ordering::Relaxed);
    let acc = state
        .store
        .get_or_create_credit_account(&principal.tenant_id, default_enforced, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let ledger = state
        .store
        .list_credit_ledger(&principal.tenant_id, 50)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let (in_grace, grace_ends_at) = match acc.soft_grace_started_at {
        Some(start) if acc.balance_nano_usd <= 0 && acc.grace_hours > 0 => {
            let end = start + Duration::hours(i64::from(acc.grace_hours));
            (now < end, Some(fmt_ts(end)))
        }
        _ => (false, None),
    };

    Ok(Json(TenantCreditsResponse {
        tenant_id: acc.tenant_id.to_string(),
        balance_nano_usd: acc.balance_nano_usd,
        lifetime_credited_nano_usd: acc.lifetime_credited_nano_usd,
        lifetime_debited_nano_usd: acc.lifetime_debited_nano_usd,
        in_grace_period: in_grace,
        grace_ends_at,
        enforced: acc.enforced,
        ledger: ledger.into_iter().map(ledger_entry_to_dto).collect(),
    }))
}

/// `POST /v1/tenants/{tenant_id}/credits/topup` (Global Admin only)
pub async fn topup_tenant_credits(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_str): Path<String>,
    headers: HeaderMap,
    Json(req): Json<TopupTenantCreditsRequest>,
) -> Result<Json<TopupTenantCreditsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTenant)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::TenantAccessDenied {
                principal_tenant: principal.tenant_id.to_string(),
                target_tenant: DEFAULT_TENANT_ID.to_string(),
            }),
            rid,
        ));
    }

    if req.amount_nano_usd <= 0 {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "amount_nano_usd must be > 0".to_string(),
            }),
            rid,
        ));
    }

    let target_tenant =
        TenantId::new(tenant_id_str).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let kind = match req.kind.as_deref() {
        Some("starter_grant") => CreditLedgerKind::StarterGrant,
        Some("refund") => CreditLedgerKind::Refund,
        Some("adjustment") => CreditLedgerKind::Adjustment,
        _ => CreditLedgerKind::TopUp,
    };
    let description = req
        .description
        .unwrap_or_else(|| "Prepaid credit top-up".to_string());
    let now = state.ops.clock.now();

    let res = state
        .store
        .credit_tenant_balance_idempotent(
            &target_tenant,
            kind,
            req.amount_nano_usd,
            req.external_ref.as_deref(),
            &description,
            req.enforce_credits,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if !res.idempotent_replay {
        super::record_system_tenant_event(
            &state,
            &target_tenant,
            EventKind::TenantCreditsCredited,
            serde_json::json!({
                "tenant_id": target_tenant.as_str(),
                "amount_nano_usd": req.amount_nano_usd,
                "balance_after_nano_usd": res.account.balance_nano_usd,
                "external_ref": req.external_ref,
                "actor": principal.subject,
            }),
            now,
        )
        .await;
    }

    Ok(Json(TopupTenantCreditsResponse {
        tenant_id: res.account.tenant_id.to_string(),
        balance_nano_usd: res.account.balance_nano_usd,
        idempotent_replay: res.idempotent_replay,
        entry: ledger_entry_to_dto(res.entry),
    }))
}

/// `POST /v1/tenants/{tenant_id}/credits/meter-storage` (Global Admin only, idempotent via `external_ref`)
pub async fn meter_tenant_storage(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id_str): Path<String>,
    headers: HeaderMap,
    Json(req): Json<MeterStorageRequest>,
) -> Result<Json<MeterStorageResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTenant)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::TenantAccessDenied {
                principal_tenant: principal.tenant_id.to_string(),
                target_tenant: DEFAULT_TENANT_ID.to_string(),
            }),
            rid,
        ));
    }

    if req.external_ref.trim().is_empty() || req.milli_gb_days == 0 {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "milli_gb_days must be > 0 and external_ref must be non-empty".to_string(),
            }),
            rid,
        ));
    }

    let target_tenant =
        TenantId::new(tenant_id_str).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let amount_nano_usd =
        state
            .ops
            .credit_pricing_snapshot()
            .cost_for(orbit_core::MeteredOperation::StorageGbDay {
                milli_gb_days: req.milli_gb_days,
            });
    let description = req
        .description
        .unwrap_or_else(|| format!("Storage metering ({} milli-GB-days)", req.milli_gb_days));
    let now = state.ops.clock.now();

    let res = state
        .store
        .debit_tenant_credits_idempotent(
            &target_tenant,
            amount_nano_usd,
            req.external_ref.trim(),
            &description,
            true,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(MeterStorageResponse {
        tenant_id: res.account.tenant_id.to_string(),
        amount_nano_usd,
        balance_nano_usd: res.account.balance_nano_usd,
        idempotent_replay: res.idempotent_replay,
    }))
}

/// `GET /v1/tenant/guardrails`
pub async fn get_tenant_guardrails(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<TenantGuardrailsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let policy = state
        .store
        .get_tenant_guardrails(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .unwrap_or_else(|| TenantGuardrailPolicy::default_for(principal.tenant_id.clone(), now));

    Ok(Json(guardrails_to_dto(policy)))
}

/// `PUT /v1/tenant/guardrails`
pub async fn update_tenant_guardrails(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<UpdateTenantGuardrailsRequest>,
) -> Result<Json<TenantGuardrailsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let mut policy = state
        .store
        .get_tenant_guardrails(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .unwrap_or_else(|| TenantGuardrailPolicy::default_for(principal.tenant_id.clone(), now));

    if let Some(mode) = req.pii_mode {
        policy.pii_mode = Some(mode);
    }
    if let Some(preset) = req.pii_preset {
        policy.pii_preset = Some(preset);
    }
    if let Some(cap) = req.daily_spend_cap_nano_usd {
        policy.daily_spend_cap_nano_usd = Some(cap);
    }
    if let Some(v) = req.enforce_loop_healing {
        policy.enforce_loop_healing = v;
    }
    if let Some(v) = req.enforce_disclosed_tool_surface {
        policy.enforce_disclosed_tool_surface = v;
    }
    policy.updated_at = now;

    let saved = state
        .store
        .upsert_tenant_guardrails(&policy)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    super::record_system_tenant_event(
        &state,
        &principal.tenant_id,
        EventKind::TenantGuardrailsUpdated,
        serde_json::json!({
            "tenant_id": principal.tenant_id.as_str(),
            "pii_mode": saved.pii_mode,
            "pii_preset": saved.pii_preset,
            "actor": principal.subject,
        }),
        now,
    )
    .await;

    Ok(Json(guardrails_to_dto(saved)))
}

pub(crate) fn tenant_profile_to_dto(
    p: orbit_core::TenantProfile,
) -> orbit_protocol::TenantProfileDto {
    orbit_protocol::TenantProfileDto {
        tenant_id: p.tenant_id.to_string(),
        account_type: p.account_type.as_str().to_string(),
        workspace_name: p.workspace_name,
        display_name: p.display_name,
        avatar_url: p.avatar_url,
        notification_preferences: orbit_protocol::TenantNotificationPreferencesDto {
            low_balance_alerts: p.notification_preferences.low_balance_alerts,
            billing_receipts: p.notification_preferences.billing_receipts,
            security_key_alerts: p.notification_preferences.security_key_alerts,
            weekly_usage_digest: p.notification_preferences.weekly_usage_digest,
        },
        workspace_slug: p.workspace_slug,
        organization_name: p.organization_name,
        role_title: p.role_title,
        team_size: p.team_size,
        compliance_preset: p.compliance_preset,
        onboarding_completed: p.onboarding_completed,
        consent: p.consent.map(|c| orbit_protocol::DpdpConsentDto {
            consent_version: c.consent_version,
            notice_purposes: c.notice_purposes,
            consented_at: fmt_ts(c.consented_at),
            actor_email: c.actor_email,
            source_ip: c.source_ip,
            withdrawn_at: c.withdrawn_at.map(fmt_ts),
        }),
        billing: orbit_protocol::TenantBillingProfileDto {
            legal_entity_name: p.billing.legal_entity_name,
            billing_email: p.billing.billing_email,
            country_code: p.billing.country_code,
            state_code: p.billing.state_code,
            billing_address: p.billing.billing_address,
            phone: p.billing.phone,
            gstin: p.billing.gstin,
        },
        deletion_requested_at: p.deletion_requested_at.map(fmt_ts),
        scheduled_purge_at: p.scheduled_purge_at.map(fmt_ts),
        updated_at: fmt_ts(p.updated_at),
    }
}

/// `GET /v1/tenant/profile` — returns tenant onboarding & billing profile (`profile: null` if unset).
pub async fn get_tenant_profile(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::TenantProfileResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let profile = state
        .store
        .get_tenant_profile(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(orbit_protocol::TenantProfileResponse {
        tenant_id: principal.tenant_id.to_string(),
        onboarding_completed: profile.as_ref().is_some_and(|p| p.onboarding_completed),
        profile: profile.map(tenant_profile_to_dto),
    }))
}

/// `PUT /v1/tenant/profile` — progressive onboarding, DPDP consent stamping, and GST billing profile.
pub async fn upsert_tenant_profile(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::UpsertTenantProfileRequest>,
) -> Result<Json<orbit_protocol::TenantProfileResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let existing = state
        .store
        .get_tenant_profile(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let account_type = match req.account_type.as_deref() {
        Some(raw) => orbit_core::AccountType::parse(raw)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?,
        None => existing
            .as_ref()
            .map(|p| p.account_type)
            .unwrap_or(orbit_core::AccountType::Individual),
    };

    let workspace_name = req
        .workspace_name
        .or_else(|| existing.as_ref().map(|p| p.workspace_name.clone()))
        .unwrap_or_default();

    let mut consent = existing.as_ref().and_then(|p| p.consent.clone());
    if req.consent_accepted == Some(true) {
        let ver = req
            .consent_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("2026-12-v1")
            .to_string();
        let should_stamp = match &consent {
            None => true,
            Some(prev) => prev.consent_version != ver || prev.withdrawn_at.is_some(),
        };
        if should_stamp {
            let source_ip = headers
                .get("x-orbit-consent-ip")
                .or_else(|| headers.get("x-forwarded-for"))
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(',').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let actor_email = req
                .actor_email
                .as_deref()
                .or_else(|| {
                    headers
                        .get("x-orbit-actor-email")
                        .and_then(|v| v.to_str().ok())
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let mut notice_purposes: Vec<String> = req
                .notice_purposes
                .unwrap_or_default()
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if notice_purposes.is_empty() {
                notice_purposes = orbit_core::DEFAULT_DPDP_NOTICE_PURPOSES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect();
            }
            consent = Some(orbit_core::DpdpConsentRecord {
                consent_version: ver,
                notice_purposes,
                consented_at: now,
                actor_email,
                source_ip,
                withdrawn_at: None,
            });
        }
    }

    let prev_billing = existing
        .as_ref()
        .map(|p| p.billing.clone())
        .unwrap_or_default();
    let billing = match req.billing {
        Some(b) => {
            let merge_opt = |incoming: Option<String>, prev: Option<String>| -> Option<String> {
                match incoming {
                    None => prev,
                    Some(raw) => {
                        let t = raw.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    }
                }
            };
            let gstin = match merge_opt(b.gstin, prev_billing.gstin) {
                Some(raw) => Some(
                    orbit_core::validate_and_normalize_gstin(&raw)
                        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?,
                ),
                None => None,
            };
            orbit_core::TenantBillingProfile {
                legal_entity_name: merge_opt(b.legal_entity_name, prev_billing.legal_entity_name),
                billing_email: merge_opt(b.billing_email, prev_billing.billing_email),
                country_code: merge_opt(b.country_code, prev_billing.country_code)
                    .map(|s| s.to_ascii_uppercase()),
                state_code: merge_opt(b.state_code, prev_billing.state_code),
                billing_address: merge_opt(b.billing_address, prev_billing.billing_address),
                phone: merge_opt(b.phone, prev_billing.phone),
                gstin,
            }
        }
        None => prev_billing,
    };

    let compliance_preset = req
        .compliance_preset
        .or_else(|| existing.as_ref().and_then(|p| p.compliance_preset.clone()));
    let onboarding_completed = req
        .onboarding_completed
        .unwrap_or_else(|| existing.as_ref().is_some_and(|p| p.onboarding_completed));

    let display_name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| existing.as_ref().and_then(|p| p.display_name.clone()));

    let avatar_url = if req.clear_avatar == Some(true) {
        None
    } else {
        req.avatar_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| existing.as_ref().and_then(|p| p.avatar_url.clone()))
    };

    let notification_preferences = req
        .notification_preferences
        .map(|np| orbit_core::TenantNotificationPreferences {
            low_balance_alerts: np.low_balance_alerts,
            billing_receipts: np.billing_receipts,
            security_key_alerts: np.security_key_alerts,
            weekly_usage_digest: np.weekly_usage_digest,
        })
        .unwrap_or_else(|| {
            existing
                .as_ref()
                .map(|p| p.notification_preferences.clone())
                .unwrap_or_default()
        });

    let profile = orbit_core::TenantProfile {
        tenant_id: principal.tenant_id.clone(),
        account_type,
        workspace_name,
        display_name,
        avatar_url,
        notification_preferences,
        workspace_slug: req
            .workspace_slug
            .or_else(|| existing.as_ref().and_then(|p| p.workspace_slug.clone())),
        organization_name: req
            .organization_name
            .or_else(|| existing.as_ref().and_then(|p| p.organization_name.clone())),
        role_title: req
            .role_title
            .or_else(|| existing.as_ref().and_then(|p| p.role_title.clone())),
        team_size: req
            .team_size
            .or_else(|| existing.as_ref().and_then(|p| p.team_size.clone())),
        compliance_preset: compliance_preset.clone(),
        onboarding_completed,
        consent,
        billing,
        deletion_requested_at: existing.as_ref().and_then(|p| p.deletion_requested_at),
        scheduled_purge_at: existing.as_ref().and_then(|p| p.scheduled_purge_at),
        updated_at: now,
    };
    profile
        .validate()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let saved = state
        .store
        .upsert_tenant_profile(&profile)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if saved.onboarding_completed {
        if let Some(email) = saved
            .consent
            .as_ref()
            .and_then(|c| c.actor_email.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let _ = state
                .store
                .upsert_tenant_member(&orbit_core::TenantMemberRecord {
                    member_id: Uuid::now_v7().to_string(),
                    tenant_id: saved.tenant_id.clone(),
                    email: email.to_ascii_lowercase(),
                    role: Role::Admin,
                    status: "active".to_string(),
                    invited_by_email: None,
                    joined_at: now,
                })
                .await;
        }
    }

    if req.apply_compliance_preset == Some(true) {
        if let Some(preset) = compliance_preset.as_deref() {
            if matches!(preset, "dpdp" | "gdpr" | "hipaa" | "ccpa" | "standard") {
                let mut policy = state
                    .store
                    .get_tenant_guardrails(&principal.tenant_id)
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?
                    .unwrap_or_else(|| {
                        TenantGuardrailPolicy::default_for(principal.tenant_id.clone(), now)
                    });
                if preset == "standard" {
                    policy.pii_mode = Some("off".to_string());
                } else {
                    policy.pii_mode = Some("mask".to_string());
                    policy.pii_preset = Some(preset.to_string());
                }
                policy.updated_at = now;
                let _ = state
                    .store
                    .upsert_tenant_guardrails(&policy)
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?;
            }
        }
    }

    Ok(Json(orbit_protocol::TenantProfileResponse {
        tenant_id: principal.tenant_id.to_string(),
        onboarding_completed: saved.onboarding_completed,
        profile: Some(tenant_profile_to_dto(saved)),
    }))
}

pub(crate) fn billing_invoice_to_dto(
    inv: orbit_core::BillingInvoiceRecord,
) -> orbit_protocol::BillingInvoiceDto {
    orbit_protocol::BillingInvoiceDto {
        invoice_id: inv.invoice_id,
        invoice_number: inv.invoice_number,
        fy_code: inv.fy_code,
        sequence_no: inv.sequence_no,
        tenant_id: inv.tenant_id.to_string(),
        external_ref: inv.external_ref,
        provider: inv.provider.as_str().to_string(),
        external_payment_id: inv.external_payment_id,
        document_kind: inv.document_kind.as_str().to_string(),
        tax_mode: inv.tax_mode.as_str().to_string(),
        currency: inv.currency,
        taxable_minor_units: inv.taxable_minor_units,
        cgst_minor_units: inv.cgst_minor_units,
        sgst_minor_units: inv.sgst_minor_units,
        igst_minor_units: inv.igst_minor_units,
        total_minor_units: inv.total_minor_units,
        credited_nano_usd: inv.credited_nano_usd,
        sac_code: inv.sac_code,
        reverse_charge: inv.reverse_charge,
        place_of_supply: inv.place_of_supply,
        supplier_snapshot_json: inv.supplier_snapshot_json,
        buyer_snapshot_json: inv.buyer_snapshot_json,
        line_description: inv.line_description,
        issued_at: fmt_ts(inv.issued_at),
    }
}

/// `GET /v1/tenant/invoices` — lists caller's own finalized CGST Rule 46 invoices/receipts.
pub async fn list_tenant_invoices(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::ListBillingInvoicesResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let rows = state
        .store
        .list_tenant_billing_invoices(&principal.tenant_id, 100)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(orbit_protocol::ListBillingInvoicesResponse {
        invoices: rows.into_iter().map(billing_invoice_to_dto).collect(),
    }))
}

/// `GET /v1/tenant/invoices/{invoice_id}` — returns a specific invoice belonging to caller's tenant.
pub async fn get_tenant_invoice(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(invoice_id): Path<String>,
) -> Result<Json<orbit_protocol::BillingInvoiceDto>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let inv = state
        .store
        .get_tenant_billing_invoice(&principal.tenant_id, &invoice_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("invoice '{invoice_id}' not found")),
                rid,
            )
        })?;

    Ok(Json(billing_invoice_to_dto(inv)))
}

/// `GET /v1/tenant/privacy/export` — zero-secret DPDP JSON export for caller's tenant.
pub async fn export_tenant_privacy_data(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::TenantPrivacyExportResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let tid = &principal.tenant_id;

    let tenant_rec = state
        .store
        .get_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let tenant_json = match tenant_rec {
        Some(t) => serde_json::json!({
            "tenant_id": t.tenant_id.as_str(),
            "display_name": t.display_name,
            "status": format!("{:?}", t.status).to_ascii_lowercase(),
            "created_at": fmt_ts(t.created_at),
        }),
        None => serde_json::json!({ "tenant_id": tid.as_str() }),
    };

    let profile = state
        .store
        .get_tenant_profile(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .map(tenant_profile_to_dto);

    let guardrails = state
        .store
        .get_tenant_guardrails(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .map(guardrails_to_dto);

    let byok_provider_hints = state
        .store
        .list_tenant_provider_keys(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(|k| orbit_protocol::TenantProviderKeyMetaDto {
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
        .collect::<Vec<_>>();

    let api_keys = state
        .store
        .list_api_keys(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(|k| orbit_protocol::AdminApiKeyMetaDto {
            key_id: k.key_id.to_string(),
            name: k.name,
            key_prefix: k.key_prefix,
            roles: k
                .roles
                .into_iter()
                .map(|r| format!("{r:?}").to_ascii_lowercase())
                .collect(),
            created_at: fmt_ts(k.created_at),
            revoked_at: k.revoked_at.map(fmt_ts),
            expires_at: k.expires_at.map(fmt_ts),
        })
        .collect::<Vec<_>>();

    let default_enforced = state
        .ops
        .cloud_credits_enabled
        .load(std::sync::atomic::Ordering::Relaxed);
    let acc = state
        .store
        .get_or_create_credit_account(tid, default_enforced, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let ledger = state
        .store
        .list_credit_ledger(tid, 500)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let (in_grace, grace_ends_at) = match acc.soft_grace_started_at {
        Some(start) if acc.balance_nano_usd <= 0 && acc.grace_hours > 0 => {
            let end = start + Duration::hours(i64::from(acc.grace_hours));
            (now < end, Some(fmt_ts(end)))
        }
        _ => (false, None),
    };

    let credit_account = orbit_protocol::TenantCreditsResponse {
        tenant_id: tid.to_string(),
        balance_nano_usd: acc.balance_nano_usd,
        lifetime_credited_nano_usd: acc.lifetime_credited_nano_usd,
        lifetime_debited_nano_usd: acc.lifetime_debited_nano_usd,
        in_grace_period: in_grace,
        grace_ends_at,
        enforced: acc.enforced,
        ledger: vec![],
    };
    let credit_ledger = ledger
        .into_iter()
        .map(|e| orbit_protocol::CreditLedgerEntryDto {
            entry_id: e.entry_id.to_string(),
            kind: e.kind.as_str().to_string(),
            amount_nano_usd: e.amount_nano_usd,
            balance_after_nano_usd: e.balance_after_nano_usd,
            external_ref: e.external_ref,
            description: e.description,
            created_at: fmt_ts(e.created_at),
        })
        .collect::<Vec<_>>();

    let invoices = state
        .store
        .list_tenant_billing_invoices(tid, 500)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(billing_invoice_to_dto)
        .collect::<Vec<_>>();

    let exported_at = fmt_ts(now);
    let canonical = serde_json::to_vec(&serde_json::json!({
        "tenant": &tenant_json,
        "profile": &profile,
        "guardrails": &guardrails,
        "byok_provider_hints": &byok_provider_hints,
        "api_keys": &api_keys,
        "credit_account": &credit_account,
        "credit_ledger": &credit_ledger,
        "invoices": &invoices,
    }))
    .unwrap_or_default();
    let export_sha256 = orbit_core::compute_data_export_digest(&canonical);

    Ok(Json(orbit_protocol::TenantPrivacyExportResponse {
        exported_at,
        export_sha256,
        tenant: tenant_json,
        profile,
        guardrails,
        byok_provider_hints,
        api_keys,
        credit_account,
        credit_ledger,
        invoices,
    }))
}

/// `POST /v1/tenant/privacy/withdraw-consent` — stamps `withdrawn_at`, suspends tenant, revokes API keys.
pub async fn withdraw_tenant_consent(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::WithdrawConsentRequest>,
) -> Result<Json<orbit_protocol::WithdrawConsentResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let tid = &principal.tenant_id;

    if let Some(mut prof) = state
        .store
        .get_tenant_profile(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    {
        if let Some(c) = prof.consent.as_mut() {
            c.withdrawn_at = Some(now);
        }
        prof.updated_at = now;
        let _ = state
            .store
            .upsert_tenant_profile(&prof)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    let _ = state
        .store
        .update_tenant_status_and_quotas(tid, Some(orbit_core::TenantStatus::Suspended), None, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let revoked_api_keys = state
        .store
        .revoke_all_api_keys_for_tenant(tid, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    super::record_system_tenant_event(
        &state,
        tid,
        EventKind::TenantUpdated,
        serde_json::json!({
            "tenant_id": tid.as_str(),
            "action": "dpdp_consent_withdrawn",
            "reason": req.reason,
            "revoked_api_keys": revoked_api_keys,
        }),
        now,
    )
    .await;

    Ok(Json(orbit_protocol::WithdrawConsentResponse {
        tenant_id: tid.to_string(),
        withdrawn_at: fmt_ts(now),
        revoked_api_keys,
        tenant_status: "suspended".to_string(),
    }))
}

/// `POST /v1/tenant/privacy/delete-workspace` — shreds BYOK keys, revokes API keys, cancels tasks, schedules 30d purge.
pub async fn delete_tenant_workspace(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::DeleteWorkspaceRequest>,
) -> Result<Json<orbit_protocol::DeleteWorkspaceResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let now = state.ops.clock.now();
    let tid = &principal.tenant_id;

    let existing_prof = state
        .store
        .get_tenant_profile(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let slug = existing_prof
        .as_ref()
        .and_then(|p| p.workspace_slug.as_deref());

    orbit_core::validate_workspace_deletion_confirmation(tid.as_str(), slug, &req.confirmation)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let kill_res = state
        .store
        .cancel_all_active_tasks_for_tenant(tid, "dpdp_workspace_deletion", now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let cancelled_tasks = kill_res.cancelled_tasks;

    let revoked_api_keys = state
        .store
        .revoke_all_api_keys_for_tenant(tid, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let deleted_byok_keys = state
        .store
        .delete_all_tenant_provider_keys(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let _ = state
        .store
        .update_tenant_status_and_quotas(tid, Some(orbit_core::TenantStatus::Suspended), None, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let scheduled_purge = now + time::Duration::days(orbit_core::DEFAULT_DELETION_PURGE_DAYS);
    if let Some(prof) = existing_prof {
        let redacted = orbit_core::redact_profile_for_deletion(&prof, now);
        let _ = state
            .store
            .upsert_tenant_profile(&redacted)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    super::record_system_tenant_event(
        &state,
        tid,
        EventKind::TenantUpdated,
        serde_json::json!({
            "tenant_id": tid.as_str(),
            "action": "dpdp_workspace_deletion_scheduled",
            "reason": req.reason,
            "cancelled_tasks": cancelled_tasks,
            "revoked_api_keys": revoked_api_keys,
            "deleted_byok_keys": deleted_byok_keys,
        }),
        now,
    )
    .await;

    Ok(Json(orbit_protocol::DeleteWorkspaceResponse {
        tenant_id: tid.to_string(),
        deletion_requested_at: fmt_ts(now),
        scheduled_purge_at: fmt_ts(scheduled_purge),
        cancelled_tasks,
        revoked_api_keys,
        deleted_byok_keys,
        retained_invoices_note:
            "Statutory tax invoices & audit logs are retained for 8 years under Indian GST law."
                .to_string(),
    }))
}

pub(crate) fn tenant_member_to_dto(
    m: orbit_core::TenantMemberRecord,
) -> orbit_protocol::TenantMemberDto {
    orbit_protocol::TenantMemberDto {
        member_id: m.member_id,
        tenant_id: m.tenant_id.to_string(),
        email: m.email,
        role: format!("{:?}", m.role).to_ascii_lowercase(),
        status: m.status,
        invited_by_email: m.invited_by_email,
        joined_at: fmt_ts(m.joined_at),
    }
}

fn tenant_invite_to_dto(inv: orbit_core::TenantInviteRecord) -> orbit_protocol::TenantInviteDto {
    orbit_protocol::TenantInviteDto {
        invite_id: inv.invite_id,
        tenant_id: inv.tenant_id.to_string(),
        email: inv.email,
        role: format!("{:?}", inv.role).to_ascii_lowercase(),
        status: inv.status.as_str().to_string(),
        invited_by_email: inv.invited_by_email,
        expires_at: fmt_ts(inv.expires_at),
        accepted_at: inv.accepted_at.map(fmt_ts),
        created_at: fmt_ts(inv.created_at),
    }
}

fn parse_human_role(raw: &str) -> Result<Role, CoreError> {
    let role = match raw.trim().to_ascii_lowercase().as_str() {
        "admin" => Role::Admin,
        "operator" => Role::Operator,
        "developer" => Role::Developer,
        "viewer" => Role::Viewer,
        "worker" => Role::Worker,
        other => {
            return Err(CoreError::InvalidInput {
                reason: format!("invalid role '{other}'"),
            })
        }
    };
    orbit_core::validate_team_invite_role(role)?;
    Ok(role)
}

/// `GET /v1/tenant/activation` — live 5-step onboarding & first-call activation progress.
pub async fn get_tenant_activation(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::TenantActivationStatusDto>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let act = state
        .store
        .get_tenant_activation_status(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(orbit_protocol::TenantActivationStatusDto {
        onboarding_completed: act.onboarding_completed,
        byok_configured: act.byok_configured,
        guardrails_configured: act.guardrails_configured,
        api_key_minted: act.api_key_minted,
        first_governed_request_received: act.first_governed_request_received,
        first_request_at: act.first_request_at.map(fmt_ts),
        completed_steps: act.completed_steps,
        total_steps: act.total_steps,
    }))
}

/// `GET /v1/tenant/team` — lists active members and invites (never returning raw tokens).
pub async fn list_tenant_team(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::ListTenantTeamResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let members = state
        .store
        .list_tenant_members(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let invites = state
        .store
        .list_tenant_invites(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(orbit_protocol::ListTenantTeamResponse {
        members: members.into_iter().map(tenant_member_to_dto).collect(),
        invites: invites.into_iter().map(tenant_invite_to_dto).collect(),
    }))
}

/// `POST /v1/tenant/team/invites` — creates a one-time Organization team invite token.
pub async fn create_tenant_invite(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::CreateTenantInviteRequest>,
) -> Result<(StatusCode, Json<orbit_protocol::CreateTenantInviteResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let profile = state
        .store
        .get_tenant_profile(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let is_org = profile
        .as_ref()
        .is_some_and(|p| p.account_type == orbit_core::AccountType::Organization);
    if !is_org {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "ORGANIZATION_REQUIRED".to_string(),
            }),
            rid,
        ));
    }

    let role =
        parse_human_role(&req.role).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let email = req.email.trim().to_ascii_lowercase();
    if !email.contains('@') || email.chars().any(char::is_whitespace) {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "invalid invite email".to_string(),
            }),
            rid,
        ));
    }

    let now = state.ops.clock.now();
    let raw_token = format!("orb_inv_{}", Uuid::new_v4().simple());
    let token_sha256 = orbit_core::hash_invite_token(&raw_token);
    let invited_by = req
        .invited_by_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&principal.subject)
        .to_string();

    let invite = orbit_core::TenantInviteRecord {
        invite_id: Uuid::now_v7().to_string(),
        tenant_id: principal.tenant_id.clone(),
        email,
        role,
        token_sha256,
        status: orbit_core::TenantInviteStatus::Pending,
        invited_by_email: invited_by,
        expires_at: now + Duration::days(7),
        accepted_at: None,
        created_at: now,
    };

    let saved = state
        .store
        .create_tenant_invite(&invite)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((
        StatusCode::CREATED,
        Json(orbit_protocol::CreateTenantInviteResponse {
            invite: tenant_invite_to_dto(saved),
            invite_token: raw_token,
        }),
    ))
}

/// `POST /v1/tenant/team/invites/{invite_id}/revoke` — revokes a pending team invite.
pub async fn revoke_tenant_invite(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(invite_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let revoked = state
        .store
        .revoke_tenant_invite(&principal.tenant_id, &invite_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(
        serde_json::json!({ "revoked": revoked, "invite_id": invite_id }),
    ))
}

/// `DELETE /v1/tenant/team/members/{member_id}` — removes an active member (last Admin protected).
pub async fn remove_tenant_member(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(member_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let removed = state
        .store
        .remove_tenant_member(&principal.tenant_id, &member_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(
        serde_json::json!({ "removed": removed, "member_id": member_id }),
    ))
}

/// `GET /v1/tenants/{tenant_id}/provider-keys`
pub async fn list_tenant_provider_keys_by_tenant(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ListTenantProviderKeysResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ReadState, rid)?;
    let keys = state
        .store
        .list_tenant_provider_keys(&tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListTenantProviderKeysResponse {
        keys: keys.into_iter().map(provider_meta_to_dto).collect(),
    }))
}

/// `POST /v1/tenants/{tenant_id}/provider-keys` (`+ Add Key` 1-to-N named keys)
pub async fn create_tenant_provider_key_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<CreateNamedProviderKeyRequest>,
) -> Result<(StatusCode, Json<TenantProviderKeyMetaDto>), ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(
        &principal,
        "POST /v1/tenants/{tenant_id}/provider-keys",
        rid,
    )?;
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let clean_name = validate_key_display_name(&req.name)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let provider_norm = req.provider.trim().to_ascii_lowercase();
    validate_provider_id(&provider_norm)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if req.api_key.trim().is_empty() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "api_key must not be empty".to_string(),
            }),
            rid,
        ));
    }

    let master_key = state
        .ops
        .vault_master_key
        .read()
        .expect("vault_master_key lock poisoned")
        .ok_or_else(|| {
            ApiError::from_state(StateError::Core(CoreError::VaultMasterKeyMissing), rid)
        })?;

    let key_id = format!("pvk_{}", Uuid::new_v4().simple());
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| {
        ApiError::from_state(
            StateError::InvalidState(format!("CSPRNG nonce failure: {e}")),
            rid,
        )
    })?;
    let ciphertext = encrypt_tenant_secret_v2(
        &master_key,
        &nonce,
        &tid,
        &key_id,
        &provider_norm,
        req.api_key.trim(),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let hint = mask_secret_hint(req.api_key.trim());
    let nonce_b64 = URL_SAFE_NO_PAD.encode(nonce);
    let ct_b64 = URL_SAFE_NO_PAD.encode(&ciphertext);
    let now = state.ops.clock.now();

    let starting_balance_nano_usd = usd_opt_to_nano(req.starting_balance_usd, rid)?;
    let saved = state
        .store
        .create_tenant_provider_key(CreateNamedProviderKeyParams {
            key_id: key_id.clone(),
            tenant_id: tid.clone(),
            name: clean_name,
            provider: provider_norm.clone(),
            key_hint: hint,
            nonce_b64,
            ciphertext_b64: ct_b64,
            key_version: 2,
            enabled: req.enabled,
            role_tags: req.role_tags,
            starting_balance_nano_usd,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if req.verify {
        let (updated, _) =
            run_live_provider_key_probe(&state, &tid, &key_id, &provider_norm, req.api_key.trim())
                .await?;
        return Ok((StatusCode::CREATED, Json(provider_meta_to_dto(updated))));
    }

    Ok((StatusCode::CREATED, Json(provider_meta_to_dto(saved))))
}

async fn run_live_provider_key_probe(
    state: &AppState,
    tid: &TenantId,
    key_id: &str,
    provider: &str,
    plaintext_key: &str,
) -> Result<(StoredProviderKeyMeta, VerifyProviderKeyResponse), ApiError> {
    let providers = if let Some(ref gw) = state.gateway {
        gw.effective_providers().await
    } else {
        orbit_core::builtin_provider_presets()
            .into_iter()
            .map(orbit_gateway::proxy::resolve_provider_env)
            .collect()
    };
    let spec = providers.into_iter().find(|p| p.provider_id == provider);
    let probe =
        orbit_gateway::proxy::probe_provider_key_live(spec.as_ref(), provider, plaintext_key).await;

    let mut openrouter_remaining: Option<Option<i64>> = None;
    if provider == "openrouter" && probe.ok {
        let is_live_openrouter = spec
            .as_ref()
            .is_none_or(|s| s.base_url.starts_with("https://openrouter.ai"));
        if is_live_openrouter {
            if let Some(rem) =
                orbit_gateway::proxy::fetch_openrouter_remaining_nano_usd(plaintext_key).await
            {
                openrouter_remaining = Some(Some(rem));
            }
        }
    }

    let safe_message = if let Some(ref gw) = state.gateway {
        gw.vault().redact(&probe.message)
    } else {
        probe.message.clone()
    }
    .replace(plaintext_key.trim(), "[REDACTED_SECRET]");
    let now = state.ops.clock.now();
    let updated = state
        .store
        .update_tenant_provider_key(UpdateNamedProviderKeyParams {
            tenant_id: tid.clone(),
            key_id: key_id.to_string(),
            name: None,
            rotated_secret: None,
            enabled: None,
            role_tags: None,
            priority_rank: None,
            starting_balance_nano_usd: None,
            provider_reported_remaining_nano_usd: openrouter_remaining,
            last_health_status: Some(probe.status.clone()),
            last_health_http_status: Some(probe.http_status),
            last_health_message: Some(Some(safe_message.clone())),
            last_health_checked_at: Some(now),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, None))?;

    let resp = VerifyProviderKeyResponse {
        key_id: updated.key_id.clone(),
        provider: updated.provider.clone(),
        ok: probe.ok,
        status: probe.status,
        http_status: probe.http_status,
        latency_ms: probe.latency_ms,
        message: safe_message,
        checked_at: fmt_ts(now),
        provider_reported_remaining_nano_usd: updated.provider_reported_remaining_nano_usd,
    };
    Ok((updated, resp))
}

/// `PATCH /v1/tenants/{tenant_id}/provider-keys/{key_id}`
pub async fn update_tenant_provider_key_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, key_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<UpdateNamedProviderKeyRequest>,
) -> Result<Json<TenantProviderKeyMetaDto>, ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(
        &principal,
        "PATCH /v1/tenants/{tenant_id}/provider-keys/{key_id}",
        rid,
    )?;
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let clean_name = req
        .name
        .as_deref()
        .map(validate_key_display_name)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let rotated_secret = if let Some(ref raw_secret) = req.api_key {
        if raw_secret.trim().is_empty() {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: "api_key must not be empty".to_string(),
                }),
                rid,
            ));
        }
        let existing = state
            .store
            .get_tenant_provider_key_encrypted_by_id(&tid, &key_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .ok_or_else(|| {
                ApiError::from_state(
                    StateError::Core(CoreError::ProviderKeyNotFound {
                        key_id: key_id.clone(),
                    }),
                    rid,
                )
            })?;
        let master_key = state
            .ops
            .vault_master_key
            .read()
            .expect("vault_master_key lock poisoned")
            .ok_or_else(|| {
                ApiError::from_state(StateError::Core(CoreError::VaultMasterKeyMissing), rid)
            })?;
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| {
            ApiError::from_state(
                StateError::InvalidState(format!("CSPRNG nonce failure: {e}")),
                rid,
            )
        })?;
        let ct = encrypt_tenant_secret_v2(
            &master_key,
            &nonce,
            &tid,
            &key_id,
            &existing.provider,
            raw_secret.trim(),
        )
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        Some((
            mask_secret_hint(raw_secret.trim()),
            URL_SAFE_NO_PAD.encode(nonce),
            URL_SAFE_NO_PAD.encode(&ct),
            2,
        ))
    } else {
        None
    };

    let starting_balance_nano_usd = match req.starting_balance_usd {
        None => None,
        Some(None) => Some(None),
        Some(Some(v)) => Some(usd_opt_to_nano(Some(v), rid)?),
    };
    let updated = state
        .store
        .update_tenant_provider_key(UpdateNamedProviderKeyParams {
            tenant_id: tid,
            key_id,
            name: clean_name,
            rotated_secret,
            enabled: req.enabled,
            role_tags: req.role_tags,
            priority_rank: req.priority_rank,
            starting_balance_nano_usd,
            provider_reported_remaining_nano_usd: None,
            last_health_status: None,
            last_health_http_status: None,
            last_health_message: None,
            last_health_checked_at: None,
            now: state.ops.clock.now(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(provider_meta_to_dto(updated)))
}

/// `DELETE /v1/tenants/{tenant_id}/provider-keys/{key_id}`
pub async fn delete_tenant_provider_key_by_id_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, key_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<DeleteNamedProviderKeyResponse>, ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(
        &principal,
        "DELETE /v1/tenants/{tenant_id}/provider-keys/{key_id}",
        rid,
    )?;
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let deleted = state
        .store
        .delete_tenant_provider_key_by_id(&tid, &key_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if !deleted {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::ProviderKeyNotFound { key_id }),
            rid,
        ));
    }
    Ok(Json(DeleteNamedProviderKeyResponse { key_id, deleted }))
}

/// `PUT /v1/tenants/{tenant_id}/provider-keys/order`
pub async fn reorder_tenant_provider_keys_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ReorderProviderKeysRequest>,
) -> Result<Json<ListTenantProviderKeysResponse>, ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(
        &principal,
        "PUT /v1/tenants/{tenant_id}/provider-keys/order",
        rid,
    )?;
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let reordered = state
        .store
        .reorder_tenant_provider_keys(&tid, &req.key_ids, state.ops.clock.now())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListTenantProviderKeysResponse {
        keys: reordered.into_iter().map(provider_meta_to_dto).collect(),
    }))
}

/// `POST /v1/tenants/{tenant_id}/provider-keys/{key_id}/verify`
pub async fn verify_tenant_provider_key_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, key_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<VerifyProviderKeyResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ReadState, rid)?;
    let enc = state
        .store
        .get_tenant_provider_key_encrypted_by_id(&tid, &key_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ProviderKeyNotFound {
                    key_id: key_id.clone(),
                }),
                rid,
            )
        })?;
    let master_key = state
        .ops
        .vault_master_key
        .read()
        .expect("vault_master_key lock poisoned")
        .ok_or_else(|| {
            ApiError::from_state(StateError::Core(CoreError::VaultMasterKeyMissing), rid)
        })?;
    let nonce_bytes = URL_SAFE_NO_PAD.decode(&enc.nonce_b64).map_err(|e| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: format!("invalid BYOK nonce: {e}"),
            }),
            rid,
        )
    })?;
    let nonce: [u8; 12] = nonce_bytes.try_into().map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "invalid BYOK nonce length".to_string(),
            }),
            rid,
        )
    })?;
    let ct = URL_SAFE_NO_PAD.decode(&enc.ciphertext_b64).map_err(|e| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: format!("invalid BYOK ciphertext: {e}"),
            }),
            rid,
        )
    })?;
    let pt = if enc.key_version >= 2 {
        decrypt_tenant_secret_v2(&master_key, &nonce, &tid, &enc.key_id, &enc.provider, &ct)
    } else {
        decrypt_tenant_secret(&master_key, &nonce, &tid, &enc.provider, &ct)
    }
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let (_, resp) = run_live_provider_key_probe(&state, &tid, &key_id, &enc.provider, &pt).await?;

    Ok(Json(resp))
}

/// `PATCH /v1/tenants/{tenant_id}/api-keys/{key_id}`
pub async fn rename_tenant_api_key_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, key_id)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Json(req): Json<RenameApiKeyRequest>,
) -> Result<Json<ApiKeyDto>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ManageTenant, rid)?;
    let clean_name = validate_key_display_name(&req.name)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let renamed = state
        .store
        .rename_api_key(&tid, key_id, &clean_name)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ops::stored_api_key_to_dto(renamed)))
}

/// `GET /v1/tenants/{tenant_id}/projects`
pub async fn list_tenant_projects_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ListProjectsResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ReadState, rid)?;
    let projects = state
        .store
        .list_tenant_projects(&tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListProjectsResponse {
        projects: projects.into_iter().map(project_to_dto).collect(),
    }))
}

/// `POST /v1/tenants/{tenant_id}/projects`
pub async fn create_tenant_project_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<ProjectDto>), ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(&principal, "POST /v1/tenants/{tenant_id}/projects", rid)?;
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let raw_slug = if req.slug.trim().is_empty() {
        orbit_core::slugify_project_name(&req.name)
    } else {
        req.slug.clone()
    };
    let slug = validate_project_slug(&raw_slug)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let routing_config_json = match (req.routing_config_json, req.routing_config) {
        (Some(raw), _) => Some(raw),
        (None, Some(val)) if !val.is_null() => Some(serde_json::to_string(&val).map_err(|e| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid routing_config: {e}"),
                }),
                rid,
            )
        })?),
        _ => None,
    };
    if let Some(ref cfg_raw) = routing_config_json {
        serde_json::from_str::<orbit_core::ProjectRoutingConfig>(cfg_raw).map_err(|e| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid routing_config_json: {e}"),
                }),
                rid,
            )
        })?;
    }
    let name = validate_key_display_name(&req.name)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(budget) = req.daily_budget_nano_usd {
        if budget < 0 {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidBudgetConfig {
                    reason: "daily_budget_nano_usd must be non-negative".to_string(),
                }),
                rid,
            ));
        }
    }
    let routing_mode = req
        .routing_mode
        .as_deref()
        .map(ProjectRoutingMode::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?
        .unwrap_or_default();

    let project = state
        .store
        .create_tenant_project(CreateProjectParams {
            project_id: format!("prj_{}", Uuid::new_v4().simple()),
            tenant_id: tid,
            slug,
            name,
            description: req.description,
            daily_budget_nano_usd: req.daily_budget_nano_usd,
            protection_enabled: req.protection_enabled,
            pii_preset_override: req.pii_preset_override,
            routing_mode,
            pinned_provider_key_ids: req.pinned_provider_key_ids,
            default_model: req.default_model.and_then(|s| {
                let t = s.trim().to_string();
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            }),
            routing_config_json,
            now: state.ops.clock.now(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(project_to_dto(project))))
}

/// `PATCH /v1/tenants/{tenant_id}/projects/{project_id}`
pub async fn update_tenant_project_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, project_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<UpdateProjectRequest>,
) -> Result<Json<ProjectDto>, ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(
        &principal,
        "PATCH /v1/tenants/{tenant_id}/projects/{project_id}",
        rid,
    )?;
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let existing_proj = state
        .store
        .get_tenant_project(&tid, &project_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ProjectNotFound {
                    project_ref: project_id.clone(),
                }),
                rid,
            )
        })?;
    authorize_project_scope(&principal, &existing_proj, rid)?;
    let name = req
        .name
        .as_deref()
        .map(validate_key_display_name)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(Some(budget)) = req.daily_budget_nano_usd {
        if budget < 0 {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidBudgetConfig {
                    reason: "daily_budget_nano_usd must be non-negative".to_string(),
                }),
                rid,
            ));
        }
    }
    let routing_mode = req
        .routing_mode
        .as_deref()
        .map(ProjectRoutingMode::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let status = req
        .status
        .as_deref()
        .map(ProjectStatus::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let routing_config_json = match (req.routing_config_json, req.routing_config) {
        (Some(raw), _) => Some(raw),
        (None, Some(Some(val))) => Some(Some(serde_json::to_string(&val).map_err(|e| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid routing_config: {e}"),
                }),
                rid,
            )
        })?)),
        (None, Some(None)) => Some(None),
        (None, None) => None,
    };
    if let Some(Some(ref cfg_raw)) = routing_config_json {
        serde_json::from_str::<orbit_core::ProjectRoutingConfig>(cfg_raw).map_err(|e| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidInput {
                    reason: format!("invalid routing_config_json: {e}"),
                }),
                rid,
            )
        })?;
    }

    let updated = state
        .store
        .update_tenant_project(UpdateProjectParams {
            tenant_id: tid,
            project_id,
            name,
            description: req.description,
            daily_budget_nano_usd: req.daily_budget_nano_usd,
            protection_enabled: req.protection_enabled,
            pii_preset_override: req.pii_preset_override,
            routing_mode,
            pinned_provider_key_ids: req.pinned_provider_key_ids,
            default_model: req.default_model.map(|opt| {
                opt.and_then(|s| {
                    let t = s.trim().to_string();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t)
                    }
                })
            }),
            routing_config_json,
            status,
            now: state.ops.clock.now(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(project_to_dto(updated)))
}

/// `GET /v1/tenants/{tenant_id}/projects/{project_id}/memory`
pub async fn list_tenant_project_memory_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, project_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<ProjectMemoryListResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ReadState, rid)?;
    let proj = state
        .store
        .get_tenant_project(&tid, &project_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ProjectNotFound {
                    project_ref: project_id.clone(),
                }),
                rid,
            )
        })?;
    authorize_project_scope(&principal, &proj, rid)?;

    let prefix = format!("proj:{}:", proj.slug);
    let now = state.ops.clock.now();
    let rows = state
        .store
        .list_shared_state_for_tenant(
            &tid,
            Some(orbit_core::StateScope::SharedProject),
            Some(tid.as_str().to_string()),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let entries: Vec<ProjectMemoryEntryDto> = rows
        .into_iter()
        .filter_map(|r| {
            let visible_key = r.key.strip_prefix(&prefix)?.to_string();
            let value_preview = r.summary.clone();
            Some(ProjectMemoryEntryDto {
                scope: r.scope.as_str().to_string(),
                scope_id: r.scope_id,
                key: visible_key,
                summary: r.summary,
                value_preview,
                version: Some(r.version),
                tags: r.tags,
                updated_at: fmt_ts(r.updated_at),
            })
        })
        .collect();
    let total_count = entries.len();

    Ok(Json(ProjectMemoryListResponse {
        project_id: proj.project_id,
        slug: proj.slug,
        entries,
        total_count,
    }))
}

/// `POST /v1/tenants/{tenant_id}/projects/{project_id}/memory`
pub async fn upsert_tenant_project_memory_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, project_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<UpsertProjectMemoryRequest>,
) -> Result<(StatusCode, Json<ProjectMemoryEntryDto>), ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let key_trimmed = req.key.trim();
    if key_trimmed.is_empty()
        || key_trimmed.len() > 128
        || key_trimmed.contains('/')
        || key_trimmed.contains("..")
    {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "memory key must be 1..=128 chars without '/' or '..'".to_string(),
            }),
            rid,
        ));
    }
    let proj = state
        .store
        .get_tenant_project(&tid, &project_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ProjectNotFound {
                    project_ref: project_id.clone(),
                }),
                rid,
            )
        })?;
    authorize_project_scope(&principal, &proj, rid)?;

    let prefix = format!("proj:{}:", proj.slug);
    let scoped_key = format!("{prefix}{key_trimmed}");
    let now = state.ops.clock.now();
    let scope_id = tid.as_str().to_string();

    // Look up existing version for clean upsert inside proj:<slug>:
    let existing = state
        .store
        .list_shared_state(
            Some(orbit_core::StateScope::SharedProject),
            Some(scope_id.clone()),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .find(|r| r.key == scoped_key);
    let expected_version = existing.as_ref().map(|r| r.version).unwrap_or(0);

    let mut tags = Vec::new();
    if req.pinned.unwrap_or(false) {
        tags.push("pinned".to_string());
    }
    tags.push(format!("project-{}", proj.slug));

    let raw_preview = match &req.value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let summary = {
        let one_line = raw_preview.replace(['\r', '\n'], " ");
        let t = one_line.trim();
        if t.is_empty() {
            None
        } else if t.chars().count() > 160 {
            let cut: String = t.chars().take(160).collect();
            Some(format!("{cut}…"))
        } else {
            Some(t.to_string())
        }
    };
    let value_preview = if raw_preview.chars().count() > 240 {
        let trunc: String = raw_preview.chars().take(240).collect();
        format!("{trunc}…")
    } else {
        raw_preview
    };

    let caller = orbit_state::StateCallerContext {
        task_id: None,
        attempt_epoch: None,
        principals: vec!["operator".to_string(), principal.subject.clone()],
    };
    let saved = state
        .store
        .write_shared_state(orbit_state::WriteStateParams {
            scope: orbit_core::StateScope::SharedProject,
            scope_id: scope_id.clone(),
            key: scoped_key,
            value: req.value,
            expected_version,
            conflict_policy: Some(orbit_core::ConflictPolicy::RejectStale),
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: summary.clone(),
            tags: tags.clone(),
            embedding: None,
            embedding_model: None,
            tenant_id: Some(tid),
            caller,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((
        StatusCode::CREATED,
        Json(ProjectMemoryEntryDto {
            scope: saved.scope.as_str().to_string(),
            scope_id: saved.scope_id,
            key: key_trimmed.to_string(),
            summary: saved.summary,
            value_preview: Some(value_preview),
            version: Some(saved.version),
            tags: saved.tags,
            updated_at: fmt_ts(saved.updated_at),
        }),
    ))
}

/// `DELETE /v1/tenants/{tenant_id}/projects/{project_id}/memory/{key}`
pub async fn delete_tenant_project_memory_key_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, project_id, mem_key)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Json<DeleteProjectMemoryKeyResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let proj = state
        .store
        .get_tenant_project(&tid, &project_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ProjectNotFound {
                    project_ref: project_id.clone(),
                }),
                rid,
            )
        })?;
    authorize_project_scope(&principal, &proj, rid)?;

    let prefix = format!("proj:{}:", proj.slug);
    let target_key = format!("{prefix}{}", mem_key.trim());
    let now = state.ops.clock.now();
    let rows = state
        .store
        .list_shared_state_for_tenant(
            &tid,
            Some(orbit_core::StateScope::SharedProject),
            Some(tid.as_str().to_string()),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let caller = orbit_state::StateCallerContext {
        task_id: None,
        attempt_epoch: None,
        principals: vec!["operator".to_string(), principal.subject.clone()],
    };
    let mut deleted = false;
    for r in rows {
        if r.key == target_key
            && state
                .store
                .delete_shared_state(orbit_state::DeleteStateParams {
                    scope: r.scope,
                    scope_id: r.scope_id,
                    key: r.key,
                    expected_version: None,
                    tenant_id: Some(tid.clone()),
                    caller: caller.clone(),
                    now,
                })
                .await
                .is_ok()
        {
            deleted = true;
        }
    }

    Ok(Json(DeleteProjectMemoryKeyResponse {
        project_id: proj.project_id,
        slug: proj.slug,
        key: mem_key,
        deleted,
    }))
}

/// `DELETE /v1/tenants/{tenant_id}/projects/{project_id}/memory`
pub async fn clear_tenant_project_memory_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, project_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<ClearProjectMemoryResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let proj = state
        .store
        .get_tenant_project(&tid, &project_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ProjectNotFound {
                    project_ref: project_id.clone(),
                }),
                rid,
            )
        })?;
    authorize_project_scope(&principal, &proj, rid)?;

    let prefix = format!("proj:{}:", proj.slug);
    let now = state.ops.clock.now();
    let rows = state
        .store
        .list_shared_state_for_tenant(
            &tid,
            Some(orbit_core::StateScope::SharedProject),
            Some(tid.as_str().to_string()),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let mut deleted_count = 0usize;
    let caller = orbit_state::StateCallerContext {
        task_id: None,
        attempt_epoch: None,
        principals: vec!["operator".to_string(), principal.subject.clone()],
    };
    for r in rows {
        if !r.key.starts_with(&prefix) {
            continue;
        }
        if state
            .store
            .delete_shared_state(orbit_state::DeleteStateParams {
                scope: r.scope,
                scope_id: r.scope_id,
                key: r.key,
                expected_version: None,
                tenant_id: Some(tid.clone()),
                caller: caller.clone(),
                now,
            })
            .await
            .is_ok()
        {
            deleted_count += 1;
        }
    }

    Ok(Json(ClearProjectMemoryResponse {
        project_id: proj.project_id,
        slug: proj.slug,
        deleted_count,
    }))
}

#[derive(Debug, serde::Deserialize)]
pub struct DeleteProjectQuery {
    #[serde(default)]
    pub force: bool,
}

/// `DELETE /v1/tenants/{tenant_id}/projects/{project_id}`
pub async fn delete_tenant_project_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, project_id)): Path<(String, String)>,
    Query(query): Query<DeleteProjectQuery>,
    headers: HeaderMap,
) -> Result<Json<DeleteProjectResponse>, ApiError> {
    let rid = req_id(&headers);
    reject_project_locked_key(
        &principal,
        "DELETE /v1/tenants/{tenant_id}/projects/{project_id}",
        rid,
    )?;
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::SubmitTask, rid)?;
    let now = state.ops.clock.now();

    // Load project first so we can revoke its scoped keys and wipe only its proj:<slug>: memory.
    let proj = state
        .store
        .get_tenant_project(&tid, &project_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ProjectNotFound {
                    project_ref: project_id.clone(),
                }),
                rid,
            )
        })?;
    authorize_project_scope(&principal, &proj, rid)?;

    // 1. Revoke all api_keys scoped to this project immediately.
    if let Ok(keys) = state.store.list_api_keys(&tid).await {
        for k in keys {
            if k.revoked_at.is_none()
                && k.project_id
                    .as_deref()
                    .is_some_and(|pid| pid == proj.project_id || pid == proj.slug)
            {
                let _ = state.store.revoke_api_key(&tid, k.key_id, now).await;
            }
        }
    }

    // 2. Wipe only this project's isolated proj:<slug>: memory entries scoped to this tenant.
    let prefix = format!("proj:{}:", proj.slug);
    if let Ok(rows) = state
        .store
        .list_shared_state_for_tenant(
            &tid,
            Some(orbit_core::StateScope::SharedProject),
            Some(tid.as_str().to_string()),
            now,
        )
        .await
    {
        let caller = orbit_state::StateCallerContext {
            task_id: None,
            attempt_epoch: None,
            principals: vec!["operator".to_string(), principal.subject.clone()],
        };
        for r in rows {
            if r.key.starts_with(&prefix) {
                let _ = state
                    .store
                    .delete_shared_state(orbit_state::DeleteStateParams {
                        scope: r.scope,
                        scope_id: r.scope_id,
                        key: r.key,
                        expected_version: None,
                        tenant_id: Some(tid.clone()),
                        caller: caller.clone(),
                        now,
                    })
                    .await;
            }
        }
    }

    let deleted = state
        .store
        .delete_tenant_project(&tid, &proj.project_id, query.force)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if !deleted {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::ProjectNotFound {
                project_ref: project_id,
            }),
            rid,
        ));
    }
    Ok(Json(DeleteProjectResponse {
        project_id: proj.project_id,
        deleted,
    }))
}

#[derive(Debug, serde::Deserialize)]
pub struct TenantDashboardQuery {
    #[serde(default)]
    pub range: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
}

/// `GET /v1/tenants/{tenant_id}/dashboard` — Unified usage, keys, crashes & billing analytics.
pub async fn get_tenant_dashboard_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    Query(query): Query<TenantDashboardQuery>,
    headers: HeaderMap,
) -> Result<Json<TenantDashboardResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ReadState, rid)?;
    let now = state.ops.clock.now();
    let range_norm = query
        .range
        .as_deref()
        .unwrap_or("7d")
        .trim()
        .to_ascii_lowercase();

    let (from_ts, to_ts) = match range_norm.as_str() {
        "today" | "1d" | "24h" => (now - time::Duration::hours(24), now),
        "30d" => (now - time::Duration::days(30), now),
        "custom" => {
            let f = query
                .from
                .as_deref()
                .and_then(|s| {
                    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
                        .ok()
                })
                .unwrap_or(now - time::Duration::days(7));
            let t = query
                .to
                .as_deref()
                .and_then(|s| {
                    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
                        .ok()
                })
                .unwrap_or(now);
            (f, t)
        }
        _ => (now - time::Duration::days(7), now),
    };

    let projects = state
        .store
        .list_tenant_projects(&tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let project_filter_id = if let Some(ref raw_p) = query.project_id {
        let trimmed = raw_p.trim();
        if trimmed.is_empty() || trimmed == "all" {
            None
        } else {
            let matched = projects
                .iter()
                .find(|p| p.project_id == trimmed || p.slug == trimmed)
                .map(|p| p.project_id.clone());
            Some(matched.unwrap_or_else(|| trimmed.to_string()))
        }
    } else {
        None
    };

    let events = state
        .store
        .list_gateway_usage_events(&tid, from_ts, to_ts, project_filter_id.as_deref())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let provider_keys = state
        .store
        .list_tenant_provider_keys(&tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let api_keys = state
        .store
        .list_api_keys(&tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let credit_acct = state
        .store
        .get_or_create_credit_account(
            &tid,
            state
                .ops
                .cloud_credits_enabled
                .load(std::sync::atomic::Ordering::Relaxed),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let ledger_entries = state
        .store
        .list_credit_ledger(&tid, 200)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let shield_report = state
        .store
        .list_admin_security_shield_events(&orbit_state::AdminSecurityShieldFilter {
            tenant_id: Some(tid.as_str().to_string()),
            kind: None,
            limit: 100,
        })
        .await
        .ok();

    let proj_name_map: std::collections::HashMap<String, String> = projects
        .iter()
        .map(|p| (p.project_id.clone(), p.name.clone()))
        .collect();

    let total_requests = events.len() as i64;
    let mut succeeded_count = 0i64;
    let mut failovers_recovered = 0i64;
    let mut loops_stopped = 0i64;
    let mut pii_masked_count = 0i64;
    let mut approx_provider_bill = 0i64;
    let mut tokens_in = 0i64;
    let mut tokens_out = 0i64;
    let mut tokens_cached = 0i64;
    let mut exact_count = 0i64;
    let mut estimated_saved = 0i64;
    let mut latencies: Vec<i64> = Vec::with_capacity(events.len());
    let mut run_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for ev in &events {
        if ev.status_code >= 200 && ev.status_code < 300 {
            succeeded_count += 1;
        }
        if ev.failover_attempts > 0 || ev.outcome == "failover_recovered" {
            failovers_recovered += 1;
        }
        if ev.outcome == "blocked_loop" {
            loops_stopped += 1;
        }
        if ev.outcome == "blocked_pii" {
            pii_masked_count += 1;
        }
        approx_provider_bill += ev.estimated_provider_cost_nano_usd;
        tokens_in += ev.input_tokens;
        tokens_out += ev.output_tokens;
        tokens_cached += ev.cached_tokens;
        if ev.tokens_exact {
            exact_count += 1;
        }
        estimated_saved += ev.saved_nano_usd;
        latencies.push(ev.latency_ms);
        if let Some(ref tid_str) = ev.task_id {
            run_ids.insert(tid_str.clone());
        }
    }
    latencies.sort_unstable();
    let p50_latency_ms = if latencies.is_empty() {
        0
    } else {
        latencies[latencies.len() / 2]
    };

    let crashes_recovered: i64 = shield_report
        .as_ref()
        .map(|s| {
            s.totals_by_kind
                .iter()
                .filter(|k| k.event_kind.contains("crash") || k.event_kind.contains("recover"))
                .map(|k| k.count as i64)
                .sum()
        })
        .unwrap_or(0);
    let duplicates_prevented: i64 = shield_report
        .as_ref()
        .map(|s| {
            s.totals_by_kind
                .iter()
                .filter(|k| {
                    k.event_kind.contains("crash")
                        || k.event_kind.contains("recover")
                        || k.event_kind.contains("outcome_unknown")
                })
                .map(|k| k.count as i64)
                .sum()
        })
        .unwrap_or(0);

    // Build hourly/daily buckets
    let use_hourly = range_norm == "today" || range_norm == "1d" || range_norm == "24h";
    let mut bucket_map: std::collections::BTreeMap<String, DashboardTimeseriesBucketDto> =
        std::collections::BTreeMap::new();
    for ev in &events {
        let ts_s = fmt_ts(ev.created_at);
        let key = if use_hourly {
            ts_s.get(0..13).unwrap_or(&ts_s).to_string() + ":00:00Z"
        } else {
            ts_s.get(0..10).unwrap_or(&ts_s).to_string() + "T00:00:00Z"
        };
        let b = bucket_map
            .entry(key.clone())
            .or_insert_with(|| DashboardTimeseriesBucketDto {
                bucket_ts: key,
                ..Default::default()
            });
        b.requests += 1;
        b.tokens_in += ev.input_tokens;
        b.tokens_out += ev.output_tokens;
        b.tokens_cached += ev.cached_tokens;
        b.approx_provider_bill_nano_usd += ev.estimated_provider_cost_nano_usd;
        b.orbit_deducted_nano_usd += ev.orbit_fee_nano_usd;
        if ev.failover_attempts > 0 || ev.outcome == "failover_recovered" {
            b.failovers += 1;
        }
        if ev.outcome == "blocked_loop" {
            b.loops_stopped += 1;
        }
        if ev.outcome == "blocked_pii" {
            b.pii_masked += 1;
        }
    }

    // Exact ORBIT deduction breakdown from tenant_credit_ledger
    let mut breakdown = OrbitDeductionBreakdownDto::default();
    let mut ledger_dtos = Vec::with_capacity(ledger_entries.len());
    for le in &ledger_entries {
        if le.created_at < from_ts || le.created_at > to_ts {
            continue;
        }
        let desc_low = le.description.to_ascii_lowercase();
        let abs_amt = (-le.amount_nano_usd).max(0);
        if le.amount_nano_usd < 0 {
            if desc_low.contains("step") {
                breakdown.durable_steps += abs_amt;
            } else if desc_low.contains("security")
                || desc_low.contains("verif")
                || desc_low.contains("pii")
            {
                breakdown.security_checks += abs_amt;
            } else if desc_low.contains("sandbox") || desc_low.contains("wasm") {
                breakdown.sandbox_compute += abs_amt;
            } else if desc_low.contains("storage") {
                breakdown.storage_gb_day += abs_amt;
            } else {
                breakdown.gateway_calls += abs_amt;
            }
        }
        let entry_type = if le.amount_nano_usd >= 0 {
            "recharge".to_string()
        } else {
            "deduction".to_string()
        };
        ledger_dtos.push(DashboardLedgerRowDto {
            entry_id: le.entry_id.to_string(),
            ts: fmt_ts(le.created_at),
            entry_type,
            operation: le.kind.as_str().to_string(),
            project_name: None,
            task_or_ref: le.external_ref.clone(),
            quantity: 1,
            unit_rate_label: le.description.clone(),
            delta_nano_usd: le.amount_nano_usd,
            balance_after_nano_usd: le.balance_after_nano_usd,
        });
    }

    // Provider key stats
    let mut provider_key_stats = Vec::with_capacity(provider_keys.len());
    for pk in &provider_keys {
        let mut reqs = 0i64;
        let mut ok_c = 0i64;
        let mut rl_c = 0i64;
        let mut err5_c = 0i64;
        let mut auth_c = 0i64;
        let mut fail_away = 0i64;
        let mut t_in = 0i64;
        let mut t_out = 0i64;
        let mut t_cached = 0i64;
        let mut cost = 0i64;
        let mut lats = Vec::new();
        let mut last_act: Option<String> = None;
        for ev in &events {
            if ev.provider_key_id.as_deref() == Some(&pk.key_id) {
                reqs += 1;
                if ev.status_code >= 200 && ev.status_code < 300 {
                    ok_c += 1;
                } else if ev.status_code == 429 {
                    rl_c += 1;
                } else if ev.status_code >= 500 {
                    err5_c += 1;
                } else if ev.status_code == 401 || ev.status_code == 402 {
                    auth_c += 1;
                }
                if ev.failover_attempts > 0 {
                    fail_away += 1;
                }
                t_in += ev.input_tokens;
                t_out += ev.output_tokens;
                t_cached += ev.cached_tokens;
                cost += ev.estimated_provider_cost_nano_usd;
                lats.push(ev.latency_ms);
                if last_act.is_none() {
                    last_act = Some(fmt_ts(ev.created_at));
                }
            }
        }
        lats.sort_unstable();
        let p50 = if lats.is_empty() {
            0
        } else {
            lats[lats.len() / 2]
        };
        let p95 = if lats.is_empty() {
            0
        } else {
            lats[(lats.len() * 95) / 100]
        };
        let share = if total_requests > 0 {
            (reqs as f64) * 100.0 / (total_requests as f64)
        } else {
            0.0
        };
        let est_rem = pk
            .provider_reported_remaining_nano_usd
            .or_else(|| pk.starting_balance_nano_usd.map(|s| (s - cost).max(0)));
        provider_key_stats.push(ProviderKeyStatDto {
            key_id: pk.key_id.clone(),
            name: pk.name.clone(),
            provider: pk.provider.clone(),
            key_hint: pk.key_hint.clone(),
            priority_rank: pk.priority_rank,
            enabled: pk.enabled,
            requests: reqs,
            traffic_share_pct: share,
            succeeded: ok_c,
            rate_limited_429: rl_c,
            upstream_errors_5xx: err5_c,
            auth_quota_errors: auth_c,
            failovers_away: fail_away,
            tokens_in: t_in,
            tokens_out: t_out,
            tokens_cached: t_cached,
            p50_ms: p50,
            p95_ms: p95,
            approx_cost_nano_usd: cost,
            starting_balance_nano_usd: pk.starting_balance_nano_usd,
            provider_reported_remaining_nano_usd: pk.provider_reported_remaining_nano_usd,
            estimated_remaining_nano_usd: est_rem,
            health_status: pk.last_health_status.clone(),
            last_active_at: last_act,
        });
    }

    // ORBIT API key stats
    let orbit_api_key_stats: Vec<OrbitApiKeyStatDto> = api_keys
        .iter()
        .map(|ak| {
            let ak_id = ak.key_id.to_string();
            let mut touched = std::collections::HashSet::new();
            for ev in &events {
                if ev.api_key_id.as_deref() == Some(&ak_id) {
                    if let Some(ref pid) = ev.project_id {
                        touched.insert(pid.clone());
                    }
                }
            }
            OrbitApiKeyStatDto {
                key_id: ak_id,
                name: ak.name.clone(),
                role: ak
                    .roles
                    .first()
                    .map(|r| format!("{r:?}").to_ascii_lowercase())
                    .unwrap_or_else(|| "developer".to_string()),
                project_id: ak.project_id.clone(),
                project_name: ak
                    .project_id
                    .as_ref()
                    .and_then(|pid| proj_name_map.get(pid).cloned()),
                requests: ak.total_requests,
                projects_touched: touched.len() as i64,
                last_used_at: ak.last_used_at.map(fmt_ts),
                revoked: ak.revoked_at.is_some(),
            }
        })
        .collect();

    // Model bill breakdown
    let pricing = orbit_gateway::PricingTable::default();
    let mut model_map: std::collections::BTreeMap<(String, String), ModelBillBreakdownDto> =
        std::collections::BTreeMap::new();
    for ev in &events {
        let k = (ev.provider.clone(), ev.model.clone());
        let rate = pricing.rate_for(&ev.model);
        let entry = model_map.entry(k).or_insert_with(|| ModelBillBreakdownDto {
            provider: ev.provider.clone(),
            model: ev.model.clone(),
            tokens_in: 0,
            tokens_out: 0,
            tokens_cached: 0,
            input_rate_per_1m_usd: (rate.input_nano_usd_per_1m as f64) / 1_000_000_000.0,
            output_rate_per_1m_usd: (rate.output_nano_usd_per_1m as f64) / 1_000_000_000.0,
            tokens_exact: true,
            approx_cost_nano_usd: 0,
        });
        entry.tokens_in += ev.input_tokens;
        entry.tokens_out += ev.output_tokens;
        entry.tokens_cached += ev.cached_tokens;
        if !ev.tokens_exact {
            entry.tokens_exact = false;
        }
        entry.approx_cost_nano_usd += ev.estimated_provider_cost_nano_usd;
    }

    // Project summaries
    let project_summaries: Vec<DashboardProjectSummaryDto> = projects
        .iter()
        .map(|p| {
            let mut p_reqs = 0i64;
            let mut p_toks = 0i64;
            for ev in &events {
                if ev.project_id.as_deref() == Some(&p.project_id) {
                    p_reqs += 1;
                    p_toks += ev.input_tokens + ev.output_tokens;
                }
            }
            DashboardProjectSummaryDto {
                project_id: p.project_id.clone(),
                slug: p.slug.clone(),
                name: p.name.clone(),
                daily_budget_nano_usd: p.daily_budget_nano_usd,
                daily_spent_nano_usd: p.daily_spent_nano_usd,
                total_tokens: p_toks,
                requests: p_reqs,
                status: p.status.as_str().to_string(),
            }
        })
        .collect();

    // Incident feed
    let mut incident_feed: Vec<DashboardIncidentDto> = Vec::new();
    for ev in &events {
        if ev.failover_attempts > 0 || ev.status_code >= 400 || ev.outcome != "succeeded" {
            let category = if ev.failover_attempts > 0 || ev.outcome == "failover_recovered" {
                "failover"
            } else if ev.outcome == "blocked_loop" {
                "loop"
            } else if ev.outcome == "blocked_pii" {
                "pii"
            } else if ev.outcome == "blocked_budget" {
                "budget"
            } else {
                "error"
            };
            let plain = if category == "failover" {
                format!(
                    "Primary key hit a temporary limit and auto-switched to '{}' ({} retry).",
                    ev.provider_key_name.as_deref().unwrap_or("backup key"),
                    ev.failover_attempts
                )
            } else {
                format!(
                    "Request ended with {} ({}).",
                    ev.status_code,
                    ev.error_code.as_deref().unwrap_or(&ev.outcome)
                )
            };
            incident_feed.push(DashboardIncidentDto {
                ts: fmt_ts(ev.created_at),
                project_name: ev
                    .project_id
                    .as_ref()
                    .and_then(|pid| proj_name_map.get(pid).cloned()),
                category: category.to_string(),
                provider_key_name: ev.provider_key_name.clone(),
                fallback_key_name: if category == "failover" {
                    ev.provider_key_name.clone()
                } else {
                    None
                },
                plain_summary: plain,
                saved_nano_usd: ev.saved_nano_usd,
                raw_error_code: ev.error_code.clone(),
                task_id: ev.task_id.clone(),
                attempt_epoch: ev.attempt_epoch,
            });
        }
    }

    Ok(Json(TenantDashboardResponse {
        tenant_id: tid.as_str().to_string(),
        range: range_norm,
        from_ts: fmt_ts(from_ts),
        to_ts: fmt_ts(to_ts),
        kpis: DashboardKpisDto {
            orbit_balance_nano_usd: credit_acct.balance_nano_usd,
            enforce_credits: credit_acct.enforced,
            approx_provider_bill_nano_usd: approx_provider_bill,
            tokens_in,
            tokens_out,
            tokens_cached,
            tokens_exact_ratio: if total_requests > 0 {
                (exact_count as f64) / (total_requests as f64)
            } else {
                1.0
            },
            total_requests,
            total_runs: run_ids.len() as i64,
            success_rate_pct: if total_requests > 0 {
                (succeeded_count as f64) * 100.0 / (total_requests as f64)
            } else {
                100.0
            },
            p50_latency_ms,
            crashes_recovered,
            failovers_recovered,
            duplicates_prevented,
            loops_stopped,
            pii_masked_count,
            estimated_saved_nano_usd: estimated_saved,
        },
        timeseries: bucket_map.into_values().collect(),
        orbit_deduction_breakdown: breakdown,
        provider_key_stats,
        orbit_api_key_stats,
        model_bill_breakdown: model_map.into_values().collect(),
        project_summaries,
        incident_feed,
        ledger: ledger_dtos,
    }))
}

fn is_internal_portal_key_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "cloud-sdk-key" || lower == "orbit-cloud-portal-bff"
}

fn encrypt_api_key_blob(
    master_key: &[u8; 32],
    tenant_id: &TenantId,
    key_id: Uuid,
    plaintext: &str,
) -> Result<Vec<u8>, CoreError> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| CoreError::InvalidInput {
        reason: format!("CSPRNG nonce error: {e}"),
    })?;
    let ct = orbit_core::encrypt_tenant_secret_v2(
        master_key,
        &nonce,
        tenant_id,
        &key_id.to_string(),
        "orbit_api_key",
        plaintext,
    )?;
    let mut blob = Vec::with_capacity(12 + ct.len());
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ct);
    Ok(blob)
}

fn decrypt_api_key_blob(
    master_key: &[u8; 32],
    tenant_id: &TenantId,
    key_id: Uuid,
    blob: &[u8],
) -> Result<String, CoreError> {
    if blob.len() <= 12 {
        return Err(CoreError::InvalidInput {
            reason: "corrupt encrypted API key blob".to_string(),
        });
    }
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&blob[..12]);
    let ct = &blob[12..];
    orbit_core::decrypt_tenant_secret_v2(
        master_key,
        &nonce,
        tenant_id,
        &key_id.to_string(),
        "orbit_api_key",
        ct,
    )
}

/// `POST /v1/tenants/{tenant_id}/api-keys/{key_id}/reveal`
/// Decrypts a tenant's retrievable API key in memory, emits an audit event, and returns it with `Cache-Control: no-store`.
pub async fn reveal_tenant_api_key_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, key_id)): Path<(String, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ManageTenant, rid)?;
    let stored = state
        .store
        .get_api_key(&tid, key_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("api_key {key_id}")), rid)
        })?;

    if is_internal_portal_key_name(&stored.name) {
        return Err(ApiError {
            status: StatusCode::FORBIDDEN,
            body: ApiErrorResponse::new(
                "INTERNAL_KEY_PROTECTED",
                "Internal portal system keys cannot be revealed.",
                false,
                rid,
            ),
        });
    }
    if stored.revoked_at.is_some() {
        return Err(ApiError {
            status: StatusCode::GONE,
            body: ApiErrorResponse::new(
                "API_KEY_REVOKED",
                "Revoked API keys cannot be revealed.",
                false,
                rid,
            ),
        });
    }
    let Some(blob) = stored.encrypted_secret_blob.as_deref() else {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            body: ApiErrorResponse::new(
                "LEGACY_KEY_NOT_RETRIEVABLE",
                "This legacy API key was minted before encrypted storage. Generate a replacement key to enable copy-on-demand.",
                false,
                rid,
            ),
        });
    };
    let master_key = state.ops.vault_master_key().ok_or_else(|| ApiError {
        status: StatusCode::SERVICE_UNAVAILABLE,
        body: ApiErrorResponse::new(
            "VAULT_MASTER_KEY_MISSING",
            "ORBIT_VAULT_MASTER_KEY is not configured.",
            false,
            rid,
        ),
    })?;
    let api_key = decrypt_api_key_blob(&master_key, &tid, stored.key_id, blob)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let masked_key =
        orbit_core::mask_orbit_api_key(&stored.key_prefix, stored.key_suffix.as_deref());
    let now = state.ops.clock.now();
    record_system_tenant_event(
        &state,
        &tid,
        EventKind::ApiKeyIssued,
        serde_json::json!({
            "action": "api_key_revealed",
            "key_id": stored.key_id,
            "key_name": stored.name,
            "project_id": stored.project_id,
            "revealed_by": principal.subject,
        }),
        now,
    )
    .await;

    let mut resp = Json(RevealApiKeyResponse {
        key_id: stored.key_id,
        api_key,
        masked_key,
    })
    .into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(resp)
}

/// `POST /v1/tenants/{tenant_id}/api-keys/{key_id}/rotate`
/// Creates a fresh retrievable replacement key inheriting `project_id` and `roles`,
/// optionally revoking the old key atomically (`revoke_old: true` by default).
pub async fn rotate_tenant_api_key_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, key_id)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Json(req): Json<RotateApiKeyRequest>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ManageTenant, rid)?;
    let old = state
        .store
        .get_api_key(&tid, key_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("api_key {key_id}")), rid)
        })?;

    if is_internal_portal_key_name(&old.name) {
        return Err(ApiError {
            status: StatusCode::FORBIDDEN,
            body: ApiErrorResponse::new(
                "INTERNAL_KEY_PROTECTED",
                "Internal portal system keys cannot be rotated.",
                false,
                rid,
            ),
        });
    }

    let now = state.ops.clock.now();
    let new_name = match req.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => validate_key_display_name(n)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?,
        None => {
            let candidate = format!("{} (rotated)", old.name);
            let truncated: String = candidate.chars().take(64).collect();
            validate_key_display_name(&truncated)
                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?
        }
    };

    let (plaintext_key, key_prefix, key_suffix, key_hash_sha256) =
        crate::auth::generate_scoped_orbit_api_key(old.project_id.is_some());
    let new_key_id = Uuid::new_v4();
    let encrypted_secret_blob = state
        .ops
        .vault_master_key()
        .and_then(|mk| encrypt_api_key_blob(&mk, &tid, new_key_id, &plaintext_key).ok());
    let created = state
        .store
        .create_api_key(CreateApiKeyParams {
            key_id: new_key_id,
            tenant_id: tid.clone(),
            name: new_name,
            project_id: old.project_id.clone(),
            key_prefix,
            key_suffix: Some(key_suffix),
            key_hash_sha256,
            encrypted_secret_blob,
            roles: old.roles.clone(),
            expires_at: old.expires_at,
            created_at: now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if req.revoke_old {
        if let Err(err) = state.store.revoke_api_key(&tid, old.key_id, now).await {
            // Best-effort rollback of the newly minted key so we never return 201 with an active old key.
            let _ = state.store.revoke_api_key(&tid, created.key_id, now).await;
            return Err(ApiError::from_state(err, rid));
        }
    }
    record_system_tenant_event(
        &state,
        &tid,
        EventKind::ApiKeyIssued,
        serde_json::json!({
            "action": "api_key_rotated",
            "old_key_id": old.key_id,
            "new_key_id": created.key_id,
            "revoke_old": req.revoke_old,
            "project_id": created.project_id,
            "rotated_by": principal.subject,
        }),
        now,
    )
    .await;

    let mut resp = (
        StatusCode::CREATED,
        Json(CreateApiKeyResponse {
            key: ops::stored_api_key_to_dto(created),
            plaintext_key,
        }),
    )
        .into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(resp)
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct ProjectLogsQuery {
    pub severity: Option<String>,
    pub api_key_id: Option<String>,
    pub search: Option<String>,
    pub limit: Option<usize>,
}

/// `GET /v1/tenants/{tenant_id}/projects/{project_id}/logs`
/// Returns strictly tenant- & project-scoped gateway/API-key logs with deterministic severity classification.
pub async fn list_project_logs_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, project_ref)): Path<(String, String)>,
    headers: HeaderMap,
    Query(q): Query<ProjectLogsQuery>,
) -> Result<Json<ListProjectLogsResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = authorize_tenant_scope(&principal, &tenant_id, AuthAction::ReadState, rid)?;
    let proj = state
        .store
        .get_tenant_project(&tid, &project_ref)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ProjectNotFound {
                    project_ref: project_ref.clone(),
                }),
                rid,
            )
        })?;
    authorize_project_scope(&principal, &proj, rid)?;

    let now = state.ops.clock.now();
    let from_ts = now - time::Duration::days(30);
    let usage_rows = state
        .store
        .list_gateway_usage_events(&tid, from_ts, now, Some(&proj.project_id))
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let key_names: std::collections::BTreeMap<String, String> = state
        .store
        .list_api_keys(&tid)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|k| (k.key_id.to_string(), k.name))
        .collect();

    let severity_filter = q
        .severity
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "all".to_string());
    let key_filter = q
        .api_key_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all");
    let search_filter = q
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let limit = q.limit.unwrap_or(100).clamp(1, 500);

    let mut all_entries: Vec<ProjectLogEntryDto> = Vec::with_capacity(usage_rows.len());
    let mut critical_count = 0usize;
    let mut warning_count = 0usize;

    for row in usage_rows {
        let code_str = row.error_code.clone().unwrap_or_default();
        let taint_tainted = code_str.to_ascii_uppercase().contains("TAINT")
            || row.outcome.to_ascii_lowercase().contains("taint");
        let severity = orbit_core::classify_project_log_severity(
            &code_str,
            Some(row.status_code),
            taint_tainted,
        )
        .to_string();
        if severity == "critical" {
            critical_count += 1;
        } else if severity == "warning" {
            warning_count += 1;
        }
        let api_key_name = row
            .api_key_id
            .as_deref()
            .and_then(|id| key_names.get(id).cloned());
        let ts_str = row
            .created_at
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let message = if !code_str.is_empty() {
            format!(
                "{} on {} (HTTP {}) — {}",
                code_str, row.model, row.status_code, row.outcome
            )
        } else {
            format!(
                "{} {} (HTTP {}, {}ms)",
                row.provider, row.model, row.status_code, row.latency_ms
            )
        };
        all_entries.push(ProjectLogEntryDto {
            log_id: row.id,
            timestamp: ts_str,
            severity,
            event_type: row.outcome.clone(),
            code: row.error_code,
            api_key_id: row.api_key_id,
            api_key_name,
            model: Some(row.model),
            provider_key_name: row.provider_key_name,
            http_status: Some(row.status_code),
            latency_ms: row.latency_ms,
            cost_nano_usd: row.orbit_fee_nano_usd,
            message,
            details: serde_json::json!({
                "provider": row.provider,
                "failover_attempts": row.failover_attempts,
                "input_tokens": row.input_tokens,
                "output_tokens": row.output_tokens,
                "task_id": row.task_id,
            }),
        });
    }

    let filtered: Vec<ProjectLogEntryDto> = all_entries
        .into_iter()
        .filter(|e| severity_filter == "all" || e.severity == severity_filter)
        .filter(|e| key_filter.is_none_or(|kf| e.api_key_id.as_deref() == Some(kf)))
        .filter(|e| {
            search_filter.as_ref().is_none_or(|sf| {
                e.message.to_ascii_lowercase().contains(sf)
                    || e.code
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .contains(sf)
                    || e.api_key_name
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .contains(sf)
                    || e.model
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .contains(sf)
            })
        })
        .take(limit)
        .collect();

    Ok(Json(ListProjectLogsResponse {
        project_id: proj.project_id,
        project_slug: proj.slug,
        critical_count,
        warning_count,
        total_count: filtered.len(),
        logs: filtered,
    }))
}
