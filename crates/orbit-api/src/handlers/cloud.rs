use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use orbit_core::{
    authorize_action, encrypt_tenant_secret, mask_secret_hint, validate_provider_id, AuthAction,
    AuthPrincipal, CoreError, CreditLedgerKind, EventKind, ExecutionMode, TenantGuardrailPolicy,
    TenantId, DEFAULT_TENANT_ID,
};
use orbit_protocol::{
    CreditLedgerEntryDto, DeleteTenantProviderKeyResponse, ListTenantProviderKeysResponse,
    MeterStorageRequest, MeterStorageResponse, TenantCreditsResponse, TenantGuardrailsResponse,
    TenantProviderKeyMetaDto, TopupTenantCreditsRequest, TopupTenantCreditsResponse,
    UpdateTenantGuardrailsRequest, UpsertTenantProviderKeyRequest,
};
use orbit_state::{CreditLedgerEntry, StateError, StoredProviderKeyMeta};
use time::Duration;
use uuid::Uuid;

use super::*;

fn fmt_ts(ts: time::OffsetDateTime) -> String {
    ts.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| ts.to_string())
}

fn provider_meta_to_dto(m: StoredProviderKeyMeta) -> TenantProviderKeyMetaDto {
    TenantProviderKeyMetaDto {
        provider: m.provider,
        key_hint: m.key_hint,
        key_version: m.key_version,
        updated_at: fmt_ts(m.updated_at),
    }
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

    record_system_tenant_event(
        &state,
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
        record_system_tenant_event(
            &state,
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
        record_system_tenant_event(
            &state,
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

    record_system_tenant_event(
        &state,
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
            let clean = |v: Option<String>| {
                v.as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            };
            let gstin = match clean(b.gstin) {
                Some(raw) => Some(
                    orbit_core::validate_and_normalize_gstin(&raw)
                        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?,
                ),
                None => None,
            };
            orbit_core::TenantBillingProfile {
                legal_entity_name: clean(b.legal_entity_name),
                billing_email: clean(b.billing_email),
                country_code: clean(b.country_code).map(|s| s.to_ascii_uppercase()),
                state_code: clean(b.state_code),
                billing_address: clean(b.billing_address),
                phone: clean(b.phone),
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

    let profile = orbit_core::TenantProfile {
        tenant_id: principal.tenant_id.clone(),
        account_type,
        workspace_name,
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
            if matches!(preset, "dpdp" | "gdpr" | "hipaa" | "ccpa") {
                let mut policy = state
                    .store
                    .get_tenant_guardrails(&principal.tenant_id)
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?
                    .unwrap_or_else(|| {
                        TenantGuardrailPolicy::default_for(principal.tenant_id.clone(), now)
                    });
                policy.pii_mode = Some("mask".to_string());
                policy.pii_preset = Some(preset.to_string());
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
            provider: k.provider,
            key_hint: k.key_hint,
            key_version: k.key_version,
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

    let _ = record_system_tenant_event(
        &state,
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

    let _ = record_system_tenant_event(
        &state,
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

async fn record_system_tenant_event(
    state: &AppState,
    kind: EventKind,
    detail: serde_json::Value,
    now: time::OffsetDateTime,
) {
    let _ = state
        .store
        .record_event(orbit_state::RecordEventParams {
            workflow_id: orbit_core::WorkflowId::from_uuid(Uuid::nil()),
            task_id: None,
            attempt_epoch: None,
            execution_mode: ExecutionMode::Live,
            kind,
            detail,
            ts: now,
        })
        .await;
}
