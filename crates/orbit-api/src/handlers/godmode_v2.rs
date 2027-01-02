//! God-Mode v2 handlers: Support Inbox, Fingerprinted Error & Crash Explorer,
//! Rate-Limit Radar, Instant Reset / Boost Overrides, IP Access Rules, Anomalies,
//! Diagnostic Bundle Export, Per-Tenant Feature Flags, Targeted Notices, and Bulk Cancel.

use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use orbit_core::{
    compute_error_fingerprint, is_rule_active, normalize_error_title, redact_telemetry_json,
    redact_telemetry_text, validate_flag_key, validate_ip_or_cidr, validate_notice_fields,
    validate_support_ticket_fields, AuthPrincipal, CreditLedgerKind, ErrorGroupRecord,
    ErrorSampleRecord, IpAccessRuleRecord, RateLimitEventRecord, Role, SupportTicketRecord, TaskId,
    TenantFeatureFlagRecord, TenantId, TenantNoticeRecord, TenantRateLimitOverrideRecord,
    TenantStatus, MAX_BULK_CANCEL_TASKS, MAX_ERROR_MESSAGE_BYTES,
};
use orbit_protocol::{
    AdminAnomaliesQuery, AdminAnomaliesResponse, AdminBulkCancelTasksRequest,
    AdminBulkCancelTasksResponse, AdminDiagnosticBundleResponse, AdminErrorDetailResponse,
    AdminErrorsListResponse, AdminErrorsQuery, AdminLiveTaskDto, AdminRateLimitEventsQuery,
    AdminRateLimitEventsResponse, AdminRateLimitResetRequest, AdminRateLimitResetResponse,
    AdminSupportTicketsQuery, AdminUpdateErrorGroupRequest, AdminUpdateSupportTicketRequest,
    AdminUpdateSupportTicketResponse, AnomalyTenantMetricDto, ApiErrorResponse,
    CreateIpAccessRuleRequest, CreateSupportTicketRequest, CreateTenantNoticeRequest,
    DeleteIpAccessRuleResponse, DismissTenantNoticeResponse, ErrorGroupDto, ErrorSampleDto,
    IpAccessRuleDto, ListIpAccessRulesResponse, ListTenantFeatureFlagsResponse,
    ListTenantNoticesResponse, PublicClientErrorRequest, PublicClientErrorResponse,
    RateLimitEventDto, SupportTicketDto, SupportTicketsListResponse, TenantFeatureFlagDto,
    TenantNoticeDto, TenantRateLimitOverrideDto, UpdateTenantNoticeRequest,
    UpsertTenantFeatureFlagRequest, UpsertTenantRateLimitOverrideRequest,
};
use orbit_state::{
    AdminLiveTasksFilter, AppendAdminAuditParams, ErrorGroupFilter, RateLimitEventFilter,
    RecordErrorOccurrenceParams, StateError, SupportTicketFilter, UpdateSupportTicketParams,
};
use time::{format_description::well_known::Rfc3339, Duration as TimeDuration, OffsetDateTime};
use uuid::Uuid;

use super::{ApiError, AppState};

fn req_id(headers: &HeaderMap) -> Option<Uuid> {
    headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

fn fmt_ts(ts: OffsetDateTime) -> String {
    ts.format(&Rfc3339)
        .unwrap_or_else(|_| ts.unix_timestamp().to_string())
}

fn require_global_admin(principal: &AuthPrincipal, rid: Option<Uuid>) -> Result<(), ApiError> {
    if principal.roles.contains(&Role::Admin)
        && principal.tenant_id.as_str() == orbit_core::DEFAULT_TENANT_ID
    {
        return Ok(());
    }
    Err(ApiError {
        status: StatusCode::FORBIDDEN,
        body: ApiErrorResponse::new(
            "ADMIN_REQUIRED",
            "Platform super-admin role on the default tenant is required",
            false,
            rid,
        ),
    })
}

fn extract_admin_reason(headers: &HeaderMap, rid: Option<Uuid>) -> Result<String, ApiError> {
    let raw = headers
        .get("x-admin-reason")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    orbit_core::validate_admin_reason(raw).map_err(|e| ApiError {
        status: StatusCode::BAD_REQUEST,
        body: ApiErrorResponse::new("ADMIN_REASON_REQUIRED", e.to_string(), false, rid),
    })
}

fn resolve_actor(headers: &HeaderMap, principal: &AuthPrincipal) -> String {
    if let Some(raw) = headers
        .get("x-orbit-admin-actor")
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 160
            && trimmed
                .chars()
                .all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '\\'))
        {
            return trimmed.to_string();
        }
    }
    principal.subject.clone()
}

fn extract_actor_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

#[allow(clippy::too_many_arguments)]
async fn audit_admin_action(
    state: &AppState,
    headers: &HeaderMap,
    principal: &AuthPrincipal,
    action: &str,
    target_tenant_id: Option<&str>,
    target_resource: Option<&str>,
    reason: &str,
    before_json: Option<serde_json::Value>,
    after_json: Option<serde_json::Value>,
    now: OffsetDateTime,
) -> Result<(), StateError> {
    state
        .store
        .append_admin_audit_entry(AppendAdminAuditParams {
            entry_id: Uuid::new_v4().to_string(),
            actor: resolve_actor(headers, principal),
            actor_ip: extract_actor_ip(headers),
            action: action.to_string(),
            target_tenant_id: target_tenant_id.map(ToString::to_string),
            target_resource: target_resource.map(ToString::to_string),
            reason: reason.to_string(),
            before_json,
            after_json,
            now,
        })
        .await?;
    Ok(())
}

fn ticket_to_dto(t: SupportTicketRecord) -> SupportTicketDto {
    SupportTicketDto {
        ticket_id: t.ticket_id,
        tenant_id: t.tenant_id,
        user_email: t.user_email,
        user_name: t.user_name,
        source: t.source,
        category: t.category,
        severity: t.severity,
        status: t.status,
        subject: t.subject,
        description: t.description,
        page_url: t.page_url,
        app_version: t.app_version,
        request_id: t.request_id,
        task_id: t.task_id,
        metadata_json: t.metadata_json,
        admin_notes: t.admin_notes,
        resolution_note: t.resolution_note,
        resolved_by: t.resolved_by,
        created_at: fmt_ts(t.created_at),
        updated_at: fmt_ts(t.updated_at),
        resolved_at: t.resolved_at.map(fmt_ts),
    }
}

fn err_group_to_dto(g: ErrorGroupRecord) -> ErrorGroupDto {
    ErrorGroupDto {
        fingerprint: g.fingerprint,
        source: g.source,
        error_code: g.error_code,
        http_status: g.http_status,
        route: g.route,
        title: g.title,
        status: g.status,
        occurrence_count: g.occurrence_count,
        affected_tenants_count: g.affected_tenants_count,
        first_seen_at: fmt_ts(g.first_seen_at),
        last_seen_at: fmt_ts(g.last_seen_at),
        last_tenant_id: g.last_tenant_id,
        last_request_id: g.last_request_id,
        last_task_id: g.last_task_id,
        admin_notes: g.admin_notes,
        resolved_at: g.resolved_at.map(fmt_ts),
    }
}

fn err_sample_to_dto(s: ErrorSampleRecord) -> ErrorSampleDto {
    ErrorSampleDto {
        sample_id: s.sample_id,
        fingerprint: s.fingerprint,
        tenant_id: s.tenant_id,
        request_id: s.request_id,
        task_id: s.task_id,
        http_status: s.http_status,
        route: s.route,
        message: s.message,
        redacted_stack: s.redacted_stack,
        context_json: s.context_json,
        occurred_at: fmt_ts(s.occurred_at),
    }
}

fn rl_event_to_dto(e: RateLimitEventRecord) -> RateLimitEventDto {
    RateLimitEventDto {
        event_id: e.event_id,
        tenant_id: e.tenant_id,
        api_key_prefix: e.api_key_prefix,
        client_ip: e.client_ip,
        route: e.route,
        limit_kind: e.limit_kind,
        observed_value: e.observed_value,
        limit_value: e.limit_value,
        retry_after_secs: e.retry_after_secs,
        http_status: e.http_status,
        occurred_at: fmt_ts(e.occurred_at),
    }
}

fn override_to_dto(
    o: TenantRateLimitOverrideRecord,
    now: OffsetDateTime,
) -> TenantRateLimitOverrideDto {
    let active = is_rule_active(o.expires_at, now);
    TenantRateLimitOverrideDto {
        tenant_id: o.tenant_id,
        rpm_limit: o.rpm_limit,
        burst_limit: o.burst_limit,
        max_concurrent_tasks_override: o.max_concurrent_tasks_override,
        daily_spend_cap_override_nano_usd: o.daily_spend_cap_override_nano_usd,
        bypass_rate_limit: o.bypass_rate_limit,
        reason: o.reason,
        updated_by: o.updated_by,
        expires_at: o.expires_at.map(fmt_ts),
        updated_at: fmt_ts(o.updated_at),
        active,
    }
}

fn ip_rule_to_dto(r: IpAccessRuleRecord) -> IpAccessRuleDto {
    IpAccessRuleDto {
        rule_id: r.rule_id,
        ip_or_cidr: r.ip_or_cidr,
        action: r.action,
        reason: r.reason,
        created_by: r.created_by,
        expires_at: r.expires_at.map(fmt_ts),
        created_at: fmt_ts(r.created_at),
    }
}

fn flag_to_dto(f: TenantFeatureFlagRecord) -> TenantFeatureFlagDto {
    TenantFeatureFlagDto {
        tenant_id: f.tenant_id,
        flag_key: f.flag_key,
        enabled: f.enabled,
        reason: f.reason,
        updated_by: f.updated_by,
        updated_at: fmt_ts(f.updated_at),
    }
}

fn notice_to_dto(n: TenantNoticeRecord) -> TenantNoticeDto {
    TenantNoticeDto {
        notice_id: n.notice_id,
        target_scope: n.target_scope,
        target_tenant_id: n.target_tenant_id,
        level: n.level,
        title: n.title,
        message: n.message,
        cta_label: n.cta_label,
        cta_url: n.cta_url,
        active: n.active,
        expires_at: n.expires_at.map(fmt_ts),
        created_by: n.created_by,
        created_at: fmt_ts(n.created_at),
    }
}

async fn refresh_rate_limiter_policies(state: &AppState, now: OffsetDateTime) {
    if let (Ok(rules), Ok(overrides)) = tokio::join!(
        state.store.list_ip_access_rules(),
        state.store.list_active_tenant_rate_limit_overrides(now)
    ) {
        state
            .ops
            .rate_limiter
            .replace_policies(rules, overrides, std::time::Instant::now());
    }
}

// ---------------------------------------------------------------------------
// Customer-Facing & Public Ingestion Endpoints
// ---------------------------------------------------------------------------

/// `POST /v1/tenant/support-tickets`
pub async fn create_tenant_support_ticket(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateSupportTicketRequest>,
) -> Result<(StatusCode, Json<SupportTicketDto>), ApiError> {
    let rid = req_id(&headers);
    let now = state.ops.clock.now();
    let raw_email = req
        .user_email
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if principal.subject.contains('@') {
                &principal.subject
            } else {
                "user@tenant.local"
            }
        });
    let (email, subject, description, category, severity, source) = validate_support_ticket_fields(
        raw_email,
        &req.subject,
        &req.description,
        req.category.as_deref().unwrap_or("bug"),
        req.severity.as_deref().unwrap_or("normal"),
        "cloud",
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let meta = redact_telemetry_json(&req.metadata.unwrap_or_else(|| serde_json::json!({})));
    let rec = SupportTicketRecord {
        ticket_id: format!("tkt_{}", Uuid::new_v4().simple()),
        tenant_id: Some(principal.tenant_id.to_string()),
        user_email: email,
        user_name: req
            .user_name
            .as_deref()
            .map(|s| redact_telemetry_text(s.trim()))
            .filter(|s| !s.is_empty()),
        source,
        category,
        severity,
        status: "open".to_string(),
        subject,
        description,
        page_url: req
            .page_url
            .as_deref()
            .map(|s| redact_telemetry_text(s.trim()))
            .filter(|s| !s.is_empty()),
        app_version: req.app_version.map(|s| s.trim().to_string()),
        request_id: req.request_id.map(|s| s.trim().to_string()),
        task_id: req.task_id.map(|s| s.trim().to_string()),
        metadata_json: meta,
        admin_notes: None,
        resolution_note: None,
        resolved_by: None,
        created_at: now,
        updated_at: now,
        resolved_at: None,
    };
    let saved = state
        .store
        .create_support_ticket(&rec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(ticket_to_dto(saved))))
}

/// `GET /v1/tenant/support-tickets`
pub async fn list_tenant_support_tickets(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<SupportTicketsListResponse>, ApiError> {
    let rid = req_id(&headers);
    let (items, total) = state
        .store
        .list_support_tickets(&SupportTicketFilter {
            tenant_id: Some(principal.tenant_id.to_string()),
            limit: 50,
            offset: 0,
            ..Default::default()
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let tickets: Vec<SupportTicketDto> = items
        .into_iter()
        .map(|mut t| {
            // Never expose internal admin_notes back to tenant users.
            t.admin_notes = None;
            ticket_to_dto(t)
        })
        .collect();
    let has_more = (tickets.len() as u64) < total;
    Ok(Json(SupportTicketsListResponse {
        tickets,
        total,
        has_more,
    }))
}

/// `POST /v1/public/support-tickets` (honeypot-protected, rate-limited public submission).
pub async fn create_public_support_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateSupportTicketRequest>,
) -> Result<(StatusCode, Json<SupportTicketDto>), ApiError> {
    let rid = req_id(&headers);
    let now = state.ops.clock.now();
    // Silently drop bot submissions filling the hidden honeypot field.
    if req.website.as_deref().is_some_and(|w| !w.trim().is_empty()) {
        return Ok((
            StatusCode::CREATED,
            Json(SupportTicketDto {
                ticket_id: "tkt_accepted".to_string(),
                tenant_id: None,
                user_email: "hidden@site.local".to_string(),
                user_name: None,
                source: "site".to_string(),
                category: "suggestion".to_string(),
                severity: "low".to_string(),
                status: "open".to_string(),
                subject: "Received".to_string(),
                description: "Received".to_string(),
                page_url: None,
                app_version: None,
                request_id: None,
                task_id: None,
                metadata_json: serde_json::json!({}),
                admin_notes: None,
                resolution_note: None,
                resolved_by: None,
                created_at: fmt_ts(now),
                updated_at: fmt_ts(now),
                resolved_at: None,
            }),
        ));
    }
    let raw_email = req.user_email.as_deref().unwrap_or("");
    let (email, subject, description, category, severity, source) = validate_support_ticket_fields(
        raw_email,
        &req.subject,
        &req.description,
        req.category.as_deref().unwrap_or("complaint"),
        req.severity.as_deref().unwrap_or("normal"),
        "site",
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let meta = redact_telemetry_json(&req.metadata.unwrap_or_else(|| serde_json::json!({})));
    let rec = SupportTicketRecord {
        ticket_id: format!("tkt_{}", Uuid::new_v4().simple()),
        tenant_id: None,
        user_email: email,
        user_name: req
            .user_name
            .as_deref()
            .map(|s| redact_telemetry_text(s.trim()))
            .filter(|s| !s.is_empty()),
        source,
        category,
        severity,
        status: "open".to_string(),
        subject,
        description,
        page_url: req
            .page_url
            .as_deref()
            .map(|s| redact_telemetry_text(s.trim()))
            .filter(|s| !s.is_empty()),
        app_version: req.app_version.map(|s| s.trim().to_string()),
        request_id: req.request_id.map(|s| s.trim().to_string()),
        task_id: req.task_id.map(|s| s.trim().to_string()),
        metadata_json: meta,
        admin_notes: None,
        resolution_note: None,
        resolved_by: None,
        created_at: now,
        updated_at: now,
        resolved_at: None,
    };
    let saved = state
        .store
        .create_support_ticket(&rec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(ticket_to_dto(saved))))
}

/// `POST /v1/public/client-errors` (strictly capped 16 KB redacted frontend error ingestion).
pub async fn ingest_public_client_error(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PublicClientErrorRequest>,
) -> Result<(StatusCode, Json<PublicClientErrorResponse>), ApiError> {
    let rid = req_id(&headers);
    let ctx_len = req
        .context
        .as_ref()
        .and_then(|v| serde_json::to_vec(v).ok())
        .map_or(0, |b| b.len());
    let raw_len = req.message.len() + req.stack.as_deref().map_or(0, str::len) + ctx_len;
    if raw_len > 16_384 {
        return Err(ApiError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            body: ApiErrorResponse::new(
                "PAYLOAD_TOO_LARGE",
                "client error report exceeds 16 KiB limit",
                false,
                rid,
            ),
        });
    }
    let source = match req
        .source
        .as_deref()
        .unwrap_or("cloud_ui")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "web_ui" => "web_ui",
        "site_ui" => "site_ui",
        "worker" => "worker",
        "gateway" => "gateway",
        "sandbox" => "sandbox",
        "orbitd_api" => "orbitd_api",
        _ => "cloud_ui",
    }
    .to_string();
    let error_code = req
        .error_code
        .as_deref()
        .unwrap_or("CLIENT_ERROR")
        .trim()
        .to_ascii_uppercase();
    let clean_msg = redact_telemetry_text(req.message.trim());
    if clean_msg.is_empty() {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new("INVALID_INPUT", "message is required", false, rid),
        });
    }
    let clean_msg_bounded =
        orbit_core::truncate_utf8_bytes(&clean_msg, MAX_ERROR_MESSAGE_BYTES).to_string();
    let clean_stack = req
        .stack
        .as_deref()
        .map(redact_telemetry_text)
        .filter(|s| !s.is_empty());
    let route = req
        .route
        .as_deref()
        .map(|s| redact_telemetry_text(s.trim()))
        .filter(|s| !s.is_empty());
    let title = normalize_error_title(&clean_msg_bounded);
    let fingerprint = compute_error_fingerprint(&source, &error_code, route.as_deref(), &title);
    let ctx = redact_telemetry_json(&req.context.unwrap_or_else(|| serde_json::json!({})));
    let now = state.ops.clock.now();

    state
        .store
        .record_error_occurrence(&RecordErrorOccurrenceParams {
            sample_id: format!("err_{}", Uuid::new_v4().simple()),
            fingerprint: fingerprint.clone(),
            source,
            error_code,
            http_status: req.http_status,
            route,
            title,
            message: clean_msg_bounded,
            redacted_stack: clean_stack,
            tenant_id: req
                .tenant_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            request_id: req.request_id.map(|s| s.trim().to_string()),
            task_id: None,
            context_json: ctx,
            occurred_at: now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((
        StatusCode::ACCEPTED,
        Json(PublicClientErrorResponse {
            accepted: true,
            fingerprint,
        }),
    ))
}

/// `GET /v1/tenant/notices`
pub async fn list_tenant_effective_notices(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListTenantNoticesResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = state.ops.clock.now();
    let is_suspended = state
        .store
        .get_tenant(&principal.tenant_id)
        .await
        .ok()
        .flatten()
        .is_some_and(|t| t.status == TenantStatus::Suspended);
    let is_low_balance = state
        .store
        .get_or_create_credit_account(
            &principal.tenant_id,
            state
                .ops
                .cloud_credits_enabled
                .load(std::sync::atomic::Ordering::Relaxed),
            now,
        )
        .await
        .ok()
        .is_some_and(|acct| {
            acct.enforced
                && acct.balance_nano_usd <= orbit_core::LOW_BALANCE_WARNING_THRESHOLD_NANO_USD
        });
    let notices = state
        .store
        .list_effective_notices_for_tenant(
            principal.tenant_id.as_str(),
            is_suspended,
            is_low_balance,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListTenantNoticesResponse {
        notices: notices.into_iter().map(notice_to_dto).collect(),
    }))
}

/// `POST /v1/tenant/notices/{notice_id}/dismiss`
pub async fn dismiss_tenant_notice_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<DismissTenantNoticeResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = state.ops.clock.now();
    let ok = state
        .store
        .dismiss_tenant_notice(&notice_id, principal.tenant_id.as_str(), now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if !ok {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("notice '{notice_id}'")),
            rid,
        ));
    }
    Ok(Json(DismissTenantNoticeResponse {
        notice_id,
        dismissed: true,
    }))
}

/// `GET /v1/tenant/feature-flags`
pub async fn list_self_tenant_feature_flags(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListTenantFeatureFlagsResponse>, ApiError> {
    let rid = req_id(&headers);
    let flags = state
        .store
        .list_tenant_feature_flags(principal.tenant_id.as_str())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListTenantFeatureFlagsResponse {
        tenant_id: principal.tenant_id.to_string(),
        flags: flags.into_iter().map(flag_to_dto).collect(),
    }))
}

// ---------------------------------------------------------------------------
// Super-Admin God-Mode v2 Endpoints (All Audited)
// ---------------------------------------------------------------------------

/// `GET /v1/admin/support-tickets`
pub async fn admin_list_support_tickets(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminSupportTicketsQuery>,
    headers: HeaderMap,
) -> Result<Json<SupportTicketsListResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let (items, total) = state
        .store
        .list_support_tickets(&SupportTicketFilter {
            status: query.status,
            category: query.category,
            severity: query.severity,
            tenant_id: query.tenant_id,
            search: query.search,
            limit,
            offset,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (offset as u64).saturating_add(items.len() as u64) < total;
    Ok(Json(SupportTicketsListResponse {
        tickets: items.into_iter().map(ticket_to_dto).collect(),
        total,
        has_more,
    }))
}

/// `PATCH /v1/admin/support-tickets/{ticket_id}`
pub async fn admin_update_support_ticket(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(ticket_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AdminUpdateSupportTicketRequest>,
) -> Result<Json<AdminUpdateSupportTicketResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let actor = resolve_actor(&headers, &principal);

    if let Some(st) = req.status.as_deref() {
        if !matches!(
            st,
            "open" | "investigating" | "waiting_on_user" | "resolved" | "wont_fix"
        ) {
            return Err(ApiError {
                status: StatusCode::BAD_REQUEST,
                body: ApiErrorResponse::new("INVALID_INPUT", "invalid ticket status", false, rid),
            });
        }
    }
    if let Some(sev) = req.severity.as_deref() {
        if !matches!(sev, "low" | "normal" | "high" | "urgent") {
            return Err(ApiError {
                status: StatusCode::BAD_REQUEST,
                body: ApiErrorResponse::new("INVALID_INPUT", "invalid ticket severity", false, rid),
            });
        }
    }

    let updated = state
        .store
        .update_support_ticket(
            &ticket_id,
            &UpdateSupportTicketParams {
                status: req.status,
                severity: req.severity,
                admin_notes: req.admin_notes.map(|s| redact_telemetry_text(&s)),
                resolution_note: req.resolution_note.map(|s| redact_telemetry_text(&s)),
                resolved_by: Some(actor.clone()),
                now,
            },
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("ticket '{ticket_id}'")), rid)
        })?;

    let mut goodwill_credited_nano_usd = None;
    let mut goodwill_idempotent_replay = false;
    if let Some(amt) = req.goodwill_credit_nano_usd.filter(|&a| a > 0) {
        let Some(ref tid_str) = updated.tenant_id else {
            return Err(ApiError {
                status: StatusCode::BAD_REQUEST,
                body: ApiErrorResponse::new(
                    "INVALID_INPUT",
                    "cannot grant goodwill credit on anonymous public ticket without tenant_id",
                    false,
                    rid,
                ),
            });
        };
        let tid = TenantId::new(tid_str.clone())
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        let ext_ref = format!("goodwill_ticket_{ticket_id}");
        let topup = state
            .store
            .credit_tenant_balance_idempotent(
                &tid,
                CreditLedgerKind::Adjustment,
                amt,
                Some(&ext_ref),
                &format!("Goodwill credit for support ticket {ticket_id}"),
                None,
                now,
            )
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        goodwill_credited_nano_usd = Some(topup.entry.amount_nano_usd);
        goodwill_idempotent_replay = topup.idempotent_replay;
    }

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "support_ticket.update",
        updated.tenant_id.as_deref(),
        Some(&format!("ticket:{ticket_id}")),
        &reason,
        None,
        Some(serde_json::json!({
            "status": updated.status,
            "severity": updated.severity,
            "goodwill_credited_nano_usd": goodwill_credited_nano_usd,
            "goodwill_idempotent_replay": goodwill_idempotent_replay,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminUpdateSupportTicketResponse {
        ticket: ticket_to_dto(updated),
        goodwill_credited_nano_usd,
        goodwill_idempotent_replay,
    }))
}

/// `GET /v1/admin/errors`
pub async fn admin_list_errors(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminErrorsQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminErrorsListResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let (groups, total) = state
        .store
        .list_error_groups(&ErrorGroupFilter {
            status: query.status,
            source: query.source,
            tenant_id: query.tenant_id,
            search: query.search,
            limit,
            offset,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (offset as u64).saturating_add(groups.len() as u64) < total;
    Ok(Json(AdminErrorsListResponse {
        groups: groups.into_iter().map(err_group_to_dto).collect(),
        total,
        has_more,
    }))
}

/// `GET /v1/admin/errors/{fingerprint}`
pub async fn admin_get_error_detail(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(fingerprint): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AdminErrorDetailResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let (group, samples) = state
        .store
        .get_error_group_with_samples(&fingerprint, 25)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("error group '{fingerprint}'")),
                rid,
            )
        })?;
    Ok(Json(AdminErrorDetailResponse {
        group: err_group_to_dto(group),
        samples: samples.into_iter().map(err_sample_to_dto).collect(),
    }))
}

/// `PATCH /v1/admin/errors/{fingerprint}`
pub async fn admin_update_error_group(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(fingerprint): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AdminUpdateErrorGroupRequest>,
) -> Result<Json<ErrorGroupDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    if let Some(st) = req.status.as_deref() {
        if !matches!(
            st,
            "open" | "acknowledged" | "resolved" | "ignored" | "regression"
        ) {
            return Err(ApiError {
                status: StatusCode::BAD_REQUEST,
                body: ApiErrorResponse::new(
                    "INVALID_INPUT",
                    "invalid error group status",
                    false,
                    rid,
                ),
            });
        }
    }
    let updated = state
        .store
        .update_error_group(
            &fingerprint,
            req.status.as_deref(),
            req.admin_notes.as_deref(),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("error group '{fingerprint}'")),
                rid,
            )
        })?;

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "error_group.update",
        updated.last_tenant_id.as_deref(),
        Some(&format!("error:{fingerprint}")),
        &reason,
        None,
        Some(serde_json::json!({ "status": updated.status })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(err_group_to_dto(updated)))
}

/// `GET /v1/admin/rate-limits/events`
pub async fn admin_list_rate_limit_events(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminRateLimitEventsQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminRateLimitEventsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let (events, total) = state
        .store
        .list_rate_limit_events(&RateLimitEventFilter {
            tenant_id: query.tenant_id,
            limit_kind: query.limit_kind,
            client_ip: query.client_ip,
            limit,
            offset,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (offset as u64).saturating_add(events.len() as u64) < total;
    Ok(Json(AdminRateLimitEventsResponse {
        events: events.into_iter().map(rl_event_to_dto).collect(),
        total,
        has_more,
    }))
}

/// `POST /v1/admin/rate-limits/reset`
pub async fn admin_reset_rate_limits(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<AdminRateLimitResetRequest>,
) -> Result<Json<AdminRateLimitResetResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let (cleared_buckets, cleared_auth_fail_windows) = state
        .ops
        .rate_limiter
        .reset_bucket(req.tenant_id.as_deref(), req.client_ip.as_deref());
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "rate_limit.reset",
        req.tenant_id.as_deref(),
        req.client_ip.as_deref(),
        &reason,
        None,
        Some(serde_json::json!({
            "cleared_buckets": cleared_buckets,
            "cleared_auth_fail_windows": cleared_auth_fail_windows,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(AdminRateLimitResetResponse {
        cleared_buckets,
        cleared_auth_fail_windows,
    }))
}

/// `GET /v1/admin/tenants/{tenant_id}/rate-limit-override`
pub async fn admin_get_tenant_rate_limit_override(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Option<TenantRateLimitOverrideDto>>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let now = state.ops.clock.now();
    let rec = state
        .store
        .get_tenant_rate_limit_override(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(rec.map(|r| override_to_dto(r, now))))
}

/// `PUT /v1/admin/tenants/{tenant_id}/rate-limit-override`
pub async fn admin_upsert_tenant_rate_limit_override(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UpsertTenantRateLimitOverrideRequest>,
) -> Result<Json<TenantRateLimitOverrideDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let _ = TenantId::new(tenant_id.clone())
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let expires_at = if let Some(mins) = req.ttl_minutes {
        Some(now + TimeDuration::minutes(mins.clamp(1, 525_600) as i64))
    } else if let Some(exp_str) = req.expires_at.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(
            OffsetDateTime::parse(exp_str, &Rfc3339).map_err(|_| ApiError {
                status: StatusCode::BAD_REQUEST,
                body: ApiErrorResponse::new(
                    "INVALID_INPUT",
                    "expires_at must be valid RFC-3339",
                    false,
                    rid,
                ),
            })?,
        )
    } else {
        None
    };

    let actor = resolve_actor(&headers, &principal);
    let record = TenantRateLimitOverrideRecord {
        tenant_id: tenant_id.clone(),
        rpm_limit: req.rpm_limit,
        burst_limit: req.burst_limit,
        max_concurrent_tasks_override: req.max_concurrent_tasks_override,
        daily_spend_cap_override_nano_usd: req.daily_spend_cap_override_nano_usd,
        bypass_rate_limit: req.bypass_rate_limit,
        reason: reason.clone(),
        updated_by: actor,
        expires_at,
        updated_at: now,
    };
    let saved = state
        .store
        .upsert_tenant_rate_limit_override(&record)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    refresh_rate_limiter_policies(&state, now).await;
    // Also clear any active throttled bucket so the surge boost applies instantly.
    state.ops.rate_limiter.reset_bucket(Some(&tenant_id), None);

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "tenant.rate_limit_override.upsert",
        Some(&tenant_id),
        Some("rate_limit_override"),
        &reason,
        None,
        Some(serde_json::json!({
            "rpm_limit": saved.rpm_limit,
            "burst_limit": saved.burst_limit,
            "bypass_rate_limit": saved.bypass_rate_limit,
            "expires_at": saved.expires_at.map(fmt_ts),
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(override_to_dto(saved, now)))
}

/// `GET /v1/admin/ip-rules`
pub async fn admin_list_ip_rules(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListIpAccessRulesResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let rules = state
        .store
        .list_ip_access_rules()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListIpAccessRulesResponse {
        rules: rules.into_iter().map(ip_rule_to_dto).collect(),
    }))
}

/// `POST /v1/admin/ip-rules`
pub async fn admin_create_ip_rule(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateIpAccessRuleRequest>,
) -> Result<(StatusCode, Json<IpAccessRuleDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let canonical_ip = validate_ip_or_cidr(&req.ip_or_cidr)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let action = req.action.trim().to_ascii_lowercase();
    if action != "block" && action != "allow" {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_INPUT",
                "action must be 'block' or 'allow'",
                false,
                rid,
            ),
        });
    }
    let expires_at = req
        .ttl_minutes
        .map(|mins| now + TimeDuration::minutes(mins.clamp(1, 525_600) as i64));
    let rule = IpAccessRuleRecord {
        rule_id: format!("ipr_{}", Uuid::new_v4().simple()),
        ip_or_cidr: canonical_ip.clone(),
        action: action.clone(),
        reason: reason.clone(),
        created_by: resolve_actor(&headers, &principal),
        expires_at,
        created_at: now,
    };
    let saved = state
        .store
        .create_ip_access_rule(&rule)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    refresh_rate_limiter_policies(&state, now).await;

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "ip_rule.upsert",
        None,
        Some(&canonical_ip),
        &reason,
        None,
        Some(serde_json::json!({
            "rule_id": saved.rule_id,
            "ip_or_cidr": saved.ip_or_cidr,
            "action": saved.action,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(ip_rule_to_dto(saved))))
}

/// `DELETE /v1/admin/ip-rules/{rule_id}`
pub async fn admin_delete_ip_rule(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<DeleteIpAccessRuleResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let deleted = state
        .store
        .delete_ip_access_rule(&rule_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("ip rule '{rule_id}'")), rid)
        })?;
    refresh_rate_limiter_policies(&state, now).await;

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "ip_rule.delete",
        None,
        Some(&deleted.ip_or_cidr),
        &reason,
        Some(serde_json::json!({ "action": deleted.action })),
        None,
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(DeleteIpAccessRuleResponse {
        rule_id,
        deleted: true,
    }))
}

/// `GET /v1/admin/anomalies`
pub async fn admin_get_anomalies(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Query(query): Query<AdminAnomaliesQuery>,
    headers: HeaderMap,
) -> Result<Json<AdminAnomaliesResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let window_hours = query.window_hours.unwrap_or(24).clamp(1, 720);
    let now = state.ops.clock.now();
    let snap = state
        .store
        .get_admin_anomalies(window_hours, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(AdminAnomaliesResponse {
        window_hours,
        top_spending_tenants: snap
            .top_spending_tenants
            .into_iter()
            .map(|(tenant_id, value)| AnomalyTenantMetricDto { tenant_id, value })
            .collect(),
        top_erroring_tenants: snap
            .top_erroring_tenants
            .into_iter()
            .map(|(tenant_id, value)| AnomalyTenantMetricDto { tenant_id, value })
            .collect(),
        top_rate_limited_tenants: snap
            .top_rate_limited_tenants
            .into_iter()
            .map(|(tenant_id, value)| AnomalyTenantMetricDto { tenant_id, value })
            .collect(),
        stuck_tasks_count: snap.stuck_tasks_count,
        conflicted_tasks_count: snap.conflicted_tasks_count,
        quarantined_tasks_count: snap.quarantined_tasks_count,
        open_regression_errors_count: snap.open_regression_errors_count,
        open_support_tickets_count: snap.open_support_tickets_count,
    }))
}

/// `GET /v1/admin/tenants/{tenant_id}/diagnostic-bundle`
pub async fn admin_get_diagnostic_bundle(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AdminDiagnosticBundleResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let now = state.ops.clock.now();
    let tid = TenantId::new(tenant_id.clone())
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let tenant = state
        .store
        .get_tenant(&tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("tenant '{tenant_id}'")), rid)
        })?;
    let profile = state.store.get_tenant_profile(&tid).await.ok().flatten();
    let ov = state
        .store
        .get_tenant_rate_limit_override(&tenant_id)
        .await
        .ok()
        .flatten();
    let flags = state
        .store
        .list_tenant_feature_flags(&tenant_id)
        .await
        .unwrap_or_default();
    let recent_errors = state
        .store
        .list_error_samples_for_tenant(&tenant_id, 25)
        .await
        .unwrap_or_default();
    let (recent_rl, _) = state
        .store
        .list_rate_limit_events(&RateLimitEventFilter {
            tenant_id: Some(tenant_id.clone()),
            limit: 25,
            offset: 0,
            ..Default::default()
        })
        .await
        .unwrap_or_default();
    let tasks = state
        .store
        .list_admin_live_tasks(&AdminLiveTasksFilter {
            tenant_id: Some(tenant_id.clone()),
            status: None,
            limit: 20,
            offset: 0,
        })
        .await
        .unwrap_or_default();

    let safe_profile = redact_telemetry_json(&serde_json::json!({
        "tenant_id": tenant.tenant_id.to_string(),
        "display_name": tenant.display_name,
        "status": tenant.status,
        "account_type": profile.as_ref().map(|p| &p.account_type),
        "workspace_name": profile.as_ref().map(|p| &p.workspace_name),
    }));
    let quotas = serde_json::to_value(&tenant.quota).unwrap_or_else(|_| serde_json::json!({}));

    Ok(Json(AdminDiagnosticBundleResponse {
        tenant_id,
        generated_at: fmt_ts(now),
        profile: safe_profile,
        quotas,
        rate_limit_override: ov.map(|o| override_to_dto(o, now)),
        feature_flags: flags.into_iter().map(flag_to_dto).collect(),
        recent_errors: recent_errors.into_iter().map(err_sample_to_dto).collect(),
        recent_rate_limits: recent_rl.into_iter().map(rl_event_to_dto).collect(),
        recent_failed_or_paused_tasks: tasks
            .into_iter()
            .filter(|t| {
                matches!(
                    t.status.as_str(),
                    "failed" | "paused" | "conflicted" | "quarantined"
                )
            })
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
    }))
}

/// `GET /v1/admin/tenants/{tenant_id}/feature-flags`
pub async fn admin_list_tenant_feature_flags(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ListTenantFeatureFlagsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let flags = state
        .store
        .list_tenant_feature_flags(&tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListTenantFeatureFlagsResponse {
        tenant_id,
        flags: flags.into_iter().map(flag_to_dto).collect(),
    }))
}

/// `PUT /v1/admin/tenants/{tenant_id}/feature-flags/{flag_key}`
pub async fn admin_upsert_tenant_feature_flag(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path((tenant_id, raw_key)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<UpsertTenantFeatureFlagRequest>,
) -> Result<Json<TenantFeatureFlagDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let flag_key =
        validate_flag_key(&raw_key).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let flag = TenantFeatureFlagRecord {
        tenant_id: tenant_id.clone(),
        flag_key: flag_key.clone(),
        enabled: req.enabled,
        reason: reason.clone(),
        updated_by: resolve_actor(&headers, &principal),
        updated_at: now,
    };
    let saved = state
        .store
        .upsert_tenant_feature_flag(&flag)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "tenant.feature_flag.upsert",
        Some(&tenant_id),
        Some(&format!("flag:{flag_key}")),
        &reason,
        None,
        Some(serde_json::json!({ "flag_key": flag_key, "enabled": saved.enabled })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(flag_to_dto(saved)))
}

/// `GET /v1/admin/notices`
pub async fn admin_list_notices(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListTenantNoticesResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let notices = state
        .store
        .list_all_tenant_notices()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListTenantNoticesResponse {
        notices: notices.into_iter().map(notice_to_dto).collect(),
    }))
}

/// `POST /v1/admin/notices`
pub async fn admin_create_notice(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateTenantNoticeRequest>,
) -> Result<(StatusCode, Json<TenantNoticeDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let (target_scope, target_tenant_id, level, title, message) = validate_notice_fields(
        &req.target_scope,
        req.target_tenant_id.as_deref(),
        &req.level,
        &req.title,
        &req.message,
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let expires_at = req
        .ttl_minutes
        .map(|mins| now + TimeDuration::minutes(mins.clamp(1, 525_600) as i64));
    let notice = TenantNoticeRecord {
        notice_id: format!("ntc_{}", Uuid::new_v4().simple()),
        target_scope: target_scope.clone(),
        target_tenant_id: target_tenant_id.clone(),
        level,
        title,
        message,
        cta_label: req
            .cta_label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        cta_url: req
            .cta_url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        active: true,
        expires_at,
        created_by: resolve_actor(&headers, &principal),
        created_at: now,
    };
    let saved = state
        .store
        .create_tenant_notice(&notice)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "notice.create",
        target_tenant_id.as_deref(),
        Some(&format!("notice:{}", saved.notice_id)),
        &reason,
        None,
        Some(serde_json::json!({
            "target_scope": target_scope,
            "level": saved.level,
            "title": saved.title,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(notice_to_dto(saved))))
}

/// `PATCH /v1/admin/notices/{notice_id}`
pub async fn admin_update_notice(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateTenantNoticeRequest>,
) -> Result<Json<TenantNoticeDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let active = req.active.unwrap_or(false);
    let updated = state
        .store
        .update_tenant_notice_active(&notice_id, active)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("notice '{notice_id}'")), rid)
        })?;

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "notice.update",
        updated.target_tenant_id.as_deref(),
        Some(&format!("notice:{notice_id}")),
        &reason,
        None,
        Some(serde_json::json!({ "active": updated.active })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(notice_to_dto(updated)))
}

/// `POST /v1/admin/fleet/tasks/bulk-cancel` (capped at 50 tasks per call, audited).
pub async fn admin_bulk_cancel_tasks(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<AdminBulkCancelTasksRequest>,
) -> Result<Json<AdminBulkCancelTasksResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    if req.task_ids.is_empty() || req.task_ids.len() > MAX_BULK_CANCEL_TASKS {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_INPUT",
                format!("task_ids must contain 1..={MAX_BULK_CANCEL_TASKS} items"),
                false,
                rid,
            ),
        });
    }
    let now = state.ops.clock.now();
    let mut cancelled = Vec::new();
    let mut skipped = Vec::new();
    let mut not_found = Vec::new();

    for raw_tid in &req.task_ids {
        let Ok(uuid) = Uuid::parse_str(raw_tid.trim()) else {
            not_found.push(raw_tid.clone());
            continue;
        };
        let tid = TaskId::from_uuid(uuid);
        match state.store.get_task(tid).await {
            Ok(Some(task)) => {
                if task.record.state.is_terminal() {
                    skipped.push(raw_tid.clone());
                } else {
                    let cancel_res = state.supervisor.cancel_task(tid, reason.clone()).await;
                    if cancel_res.is_ok() {
                        cancelled.push(raw_tid.clone());
                    } else {
                        match state
                            .store
                            .transition_task(
                                tid,
                                orbit_core::TaskTransitionTrigger::Cancelled {
                                    reason: reason.clone(),
                                },
                                Some(task.record.attempt_epoch),
                                now,
                            )
                            .await
                        {
                            Ok(_) => cancelled.push(raw_tid.clone()),
                            Err(_) => skipped.push(raw_tid.clone()),
                        }
                    }
                }
            }
            Ok(None) => not_found.push(raw_tid.clone()),
            Err(_) => skipped.push(raw_tid.clone()),
        }
    }

    audit_admin_action(
        &state,
        &headers,
        &principal,
        "fleet.tasks.bulk_cancel",
        None,
        Some("fleet_tasks"),
        &reason,
        None,
        Some(serde_json::json!({
            "requested": req.task_ids.len(),
            "cancelled": cancelled.len(),
            "skipped": skipped.len(),
            "not_found": not_found.len(),
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(AdminBulkCancelTasksResponse {
        cancelled,
        skipped,
        not_found,
    }))
}
