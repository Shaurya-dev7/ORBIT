//! God-Mode v2 Part 1B handlers: Coupons/Promo Codes, Live CMS Copy & Media Library
//! (with draft/publish/rollback & safe magic-byte image uploads), Status Incidents &
//! Maintenance, Public Changelog, Server-Authoritative Credit Packs, and Audited
//! Formula-Safe CSV / Cohort Exports.

use axum::extract::{Extension, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use orbit_core::{
    compute_coupon_benefit_nano_usd, csv_escape_cell, detect_safe_image_mime,
    normalize_coupon_code, validate_cms_content, validate_coupon_spec, AuthPrincipal,
    ChangelogEntryRecord, ContentDigest, CouponRecord, CouponRedemptionRecord, CreditPackRecord,
    PayloadRef, Role, SiteCmsRevisionRecord, SiteMediaAssetRecord, StatusIncidentRecord,
    TenantStatus, MAX_MEDIA_UPLOAD_BYTES,
};
use orbit_protocol::{
    AdminCmsRevisionsResponse, AdminCouponsListResponse, AdminCouponsQuery, AdminExportQuery,
    ApiErrorResponse, ChangelogEntryDto, CouponDto, CouponRedemptionDto,
    CouponRedemptionsListResponse, CreateChangelogEntryRequest, CreateCouponRequest,
    CreateCreditPackRequest, CreateStatusIncidentRequest, CreditPackDto, DeleteSiteMediaResponse,
    ListChangelogResponse, ListCreditPacksResponse, ListSiteMediaAssetsResponse,
    ListStatusIncidentsResponse, PublicChangelogQuery, PublicCmsResponse, RedeemCouponRequest,
    RedeemCouponResponse, SaveCmsDraftRequest, SiteCmsRevisionDto, SiteMediaAssetDto,
    StatusIncidentDto, UpdateChangelogEntryRequest, UpdateCouponRequest, UpdateCreditPackRequest,
    UpdateStatusIncidentRequest, UploadSiteMediaRequest, ValidateCouponQuery,
    ValidateCouponResponse,
};
use orbit_state::{
    AdminAuditFilter, AdminLeadFilter, AdminMembersFilter, AppendAdminAuditParams,
    ErrorGroupFilter, RateLimitEventFilter, StateError, SupportTicketFilter,
};
use sha2::{Digest, Sha256};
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

fn parse_opt_ts(raw: Option<&str>, rid: Option<Uuid>) -> Result<Option<OffsetDateTime>, ApiError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    OffsetDateTime::parse(s, &Rfc3339)
        .map(Some)
        .map_err(|_| ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_TIMESTAMP",
                format!("timestamp '{s}' must be valid RFC3339"),
                false,
                rid,
            ),
        })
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

fn allow_loopback_cms_urls() -> bool {
    std::env::var("ORBIT_ENV")
        .map(|v| {
            matches!(
                v.to_ascii_lowercase().as_str(),
                "dev" | "development" | "local" | "test"
            )
        })
        .unwrap_or(true)
}

fn coupon_to_dto(c: CouponRecord) -> CouponDto {
    CouponDto {
        coupon_id: c.coupon_id,
        code: c.code,
        description: c.description,
        kind: c.kind,
        credit_amount_nano_usd: c.credit_amount_nano_usd,
        bonus_bps: c.bonus_bps,
        discount_bps: c.discount_bps,
        min_topup_nano_usd: c.min_topup_nano_usd,
        max_redemptions: c.max_redemptions,
        redeemed_count: c.redeemed_count,
        per_tenant_limit: c.per_tenant_limit,
        first_time_only: c.first_time_only,
        allowed_tenant_ids: c.allowed_tenant_ids,
        starts_at: c.starts_at.map(fmt_ts),
        expires_at: c.expires_at.map(fmt_ts),
        active: c.active,
        created_by: c.created_by,
        created_at: fmt_ts(c.created_at),
        updated_at: fmt_ts(c.updated_at),
    }
}

fn redemption_to_dto(r: CouponRedemptionRecord) -> CouponRedemptionDto {
    CouponRedemptionDto {
        redemption_id: r.redemption_id,
        coupon_id: r.coupon_id,
        code: r.code,
        tenant_id: r.tenant_id,
        kind: r.kind,
        credited_nano_usd: r.credited_nano_usd,
        applied_to_order_id: r.applied_to_order_id,
        ledger_entry_id: r.ledger_entry_id,
        redeemed_by: r.redeemed_by,
        redeemed_at: fmt_ts(r.redeemed_at),
    }
}

fn cms_to_dto(r: SiteCmsRevisionRecord) -> SiteCmsRevisionDto {
    SiteCmsRevisionDto {
        revision_id: r.revision_id,
        version_seq: r.version_seq,
        status: r.status,
        content_json: r.content_json,
        change_note: r.change_note,
        created_by: r.created_by,
        published_by: r.published_by,
        created_at: fmt_ts(r.created_at),
        published_at: r.published_at.map(fmt_ts),
    }
}

fn media_to_dto(a: SiteMediaAssetRecord) -> SiteMediaAssetDto {
    let url = format!("/v1/public/media/{}", a.media_id);
    SiteMediaAssetDto {
        media_id: a.media_id,
        slot_key: a.slot_key,
        alt_text: a.alt_text,
        content_type: a.content_type,
        byte_size: a.byte_size,
        sha256: a.sha256,
        url,
        uploaded_by: a.uploaded_by,
        created_at: fmt_ts(a.created_at),
    }
}

fn incident_to_dto(i: StatusIncidentRecord) -> StatusIncidentDto {
    StatusIncidentDto {
        incident_id: i.incident_id,
        title: i.title,
        message: i.message,
        severity: i.severity,
        status: i.status,
        is_maintenance: i.is_maintenance,
        affected_components: i.affected_components,
        updates: i.updates,
        scheduled_start_at: i.scheduled_start_at.map(fmt_ts),
        scheduled_end_at: i.scheduled_end_at.map(fmt_ts),
        resolved_at: i.resolved_at.map(fmt_ts),
        created_by: i.created_by,
        created_at: fmt_ts(i.created_at),
        updated_at: fmt_ts(i.updated_at),
    }
}

fn changelog_to_dto(e: ChangelogEntryRecord) -> ChangelogEntryDto {
    ChangelogEntryDto {
        entry_id: e.entry_id,
        slug: e.slug,
        version_tag: e.version_tag,
        title: e.title,
        category: e.category,
        summary_md: e.summary_md,
        published: e.published,
        published_at: e.published_at.map(fmt_ts),
        created_by: e.created_by,
        created_at: fmt_ts(e.created_at),
        updated_at: fmt_ts(e.updated_at),
    }
}

fn pack_to_dto(p: CreditPackRecord) -> CreditPackDto {
    CreditPackDto {
        pack_id: p.pack_id,
        currency: p.currency,
        label: p.label,
        amount_minor: p.amount_minor,
        credit_value_nano_usd: p.credit_value_nano_usd,
        bonus_bps: p.bonus_bps,
        badge_text: p.badge_text,
        sort_order: p.sort_order,
        active: p.active,
        updated_by: p.updated_by,
        updated_at: fmt_ts(p.updated_at),
    }
}

// ============================================================================
// 1. Coupons & Promo Codes
// ============================================================================

/// `GET /v1/admin/coupons`
pub async fn admin_list_coupons(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<AdminCouponsQuery>,
) -> Result<Json<AdminCouponsListResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let (rows, total) = state
        .store
        .list_coupons(limit, offset)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (offset as u64 + rows.len() as u64) < total;
    Ok(Json(AdminCouponsListResponse {
        coupons: rows.into_iter().map(coupon_to_dto).collect(),
        total,
        has_more,
    }))
}

/// `POST /v1/admin/coupons`
pub async fn admin_create_coupon(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateCouponRequest>,
) -> Result<(StatusCode, Json<CouponDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let starts_at = parse_opt_ts(req.starts_at.as_deref(), rid)?;
    let expires_at = parse_opt_ts(req.expires_at.as_deref(), rid)?;
    let (code, norm_kind) = validate_coupon_spec(
        &req.code,
        &req.kind,
        req.credit_amount_nano_usd,
        req.bonus_bps,
        req.discount_bps,
        req.min_topup_nano_usd,
        req.max_redemptions,
        req.per_tenant_limit,
        starts_at,
        expires_at,
    )
    .map_err(|e| ApiError {
        status: StatusCode::BAD_REQUEST,
        body: ApiErrorResponse::new("INVALID_COUPON", e.to_string(), false, rid),
    })?;
    let now = state.ops.clock.now();
    let rec = CouponRecord {
        coupon_id: format!("cpn_{}", Uuid::new_v4().simple()),
        code: code.clone(),
        description: req.description.trim().to_string(),
        kind: norm_kind,
        credit_amount_nano_usd: req.credit_amount_nano_usd,
        bonus_bps: req.bonus_bps,
        discount_bps: req.discount_bps,
        min_topup_nano_usd: req.min_topup_nano_usd.max(0),
        max_redemptions: req.max_redemptions,
        redeemed_count: 0,
        per_tenant_limit: req.per_tenant_limit,
        first_time_only: req.first_time_only,
        allowed_tenant_ids: req.allowed_tenant_ids,
        starts_at,
        expires_at,
        active: req.active,
        created_by: resolve_actor(&headers, &principal),
        created_at: now,
        updated_at: now,
    };
    let saved = state
        .store
        .create_coupon(&rec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "coupon.create",
        None,
        Some(&saved.coupon_id),
        &reason,
        None,
        Some(serde_json::json!({
            "code": saved.code,
            "kind": saved.kind,
            "credit_amount_nano_usd": saved.credit_amount_nano_usd,
            "bonus_bps": saved.bonus_bps,
            "discount_bps": saved.discount_bps,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(coupon_to_dto(saved))))
}

/// `PATCH /v1/admin/coupons/{coupon_id}`
pub async fn admin_update_coupon(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(coupon_id): Path<String>,
    Json(req): Json<UpdateCouponRequest>,
) -> Result<Json<CouponDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let expires_at = parse_opt_ts(req.expires_at.as_deref(), rid)?;
    let now = state.ops.clock.now();
    let updated = state
        .store
        .update_coupon(
            &coupon_id,
            req.description.as_deref(),
            req.active,
            req.max_redemptions,
            expires_at,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("COUPON_NOT_FOUND", "coupon not found", false, rid),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "coupon.update",
        None,
        Some(&coupon_id),
        &reason,
        None,
        Some(serde_json::json!({
            "active": updated.active,
            "max_redemptions": updated.max_redemptions,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(coupon_to_dto(updated)))
}

/// `DELETE /v1/admin/coupons/{coupon_id}`
pub async fn admin_delete_coupon(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(coupon_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let deleted = state
        .store
        .delete_coupon(&coupon_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("COUPON_NOT_FOUND", "coupon not found", false, rid),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "coupon.delete",
        None,
        Some(&coupon_id),
        &reason,
        Some(serde_json::json!({ "code": deleted.code })),
        None,
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(serde_json::json!({
        "coupon_id": coupon_id,
        "deleted": true,
    })))
}

/// `GET /v1/admin/coupons/{coupon_id}/redemptions`
pub async fn admin_list_coupon_redemptions(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(coupon_id): Path<String>,
) -> Result<Json<CouponRedemptionsListResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let rows = state
        .store
        .list_coupon_redemptions(Some(&coupon_id), None)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(CouponRedemptionsListResponse {
        redemptions: rows.into_iter().map(redemption_to_dto).collect(),
    }))
}

/// `GET /v1/tenant/coupons/validate?code=...&amount_nano_usd=...`
pub async fn tenant_validate_coupon(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<ValidateCouponQuery>,
) -> Result<Json<ValidateCouponResponse>, ApiError> {
    let rid = req_id(&headers);
    let code = match normalize_coupon_code(&query.code) {
        Ok(c) => c,
        Err(e) => {
            return Ok(Json(ValidateCouponResponse {
                valid: false,
                code: query.code.trim().to_ascii_uppercase(),
                kind: None,
                bonus_credit_nano_usd: 0,
                discount_nano_usd: 0,
                reason: Some(e.to_string()),
            }));
        }
    };
    let Some(coupon) = state
        .store
        .get_coupon_by_code(&code)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    else {
        return Ok(Json(ValidateCouponResponse {
            valid: false,
            code,
            kind: None,
            bonus_credit_nano_usd: 0,
            discount_nano_usd: 0,
            reason: Some("COUPON_NOT_FOUND".to_string()),
        }));
    };
    let now = state.ops.clock.now();
    if !coupon.active {
        return Ok(Json(ValidateCouponResponse {
            valid: false,
            code,
            kind: Some(coupon.kind),
            bonus_credit_nano_usd: 0,
            discount_nano_usd: 0,
            reason: Some("COUPON_INACTIVE".to_string()),
        }));
    }
    if coupon.starts_at.is_some_and(|s| now < s) {
        return Ok(Json(ValidateCouponResponse {
            valid: false,
            code,
            kind: Some(coupon.kind),
            bonus_credit_nano_usd: 0,
            discount_nano_usd: 0,
            reason: Some("COUPON_NOT_STARTED".to_string()),
        }));
    }
    if coupon.expires_at.is_some_and(|e| now >= e) {
        return Ok(Json(ValidateCouponResponse {
            valid: false,
            code,
            kind: Some(coupon.kind),
            bonus_credit_nano_usd: 0,
            discount_nano_usd: 0,
            reason: Some("COUPON_EXPIRED".to_string()),
        }));
    }
    if coupon
        .max_redemptions
        .is_some_and(|m| coupon.redeemed_count >= m)
    {
        return Ok(Json(ValidateCouponResponse {
            valid: false,
            code,
            kind: Some(coupon.kind),
            bonus_credit_nano_usd: 0,
            discount_nano_usd: 0,
            reason: Some("COUPON_EXHAUSTED".to_string()),
        }));
    }
    if !coupon.allowed_tenant_ids.is_empty()
        && !coupon
            .allowed_tenant_ids
            .iter()
            .any(|t| t == principal.tenant_id.as_str())
    {
        return Ok(Json(ValidateCouponResponse {
            valid: false,
            code,
            kind: Some(coupon.kind),
            bonus_credit_nano_usd: 0,
            discount_nano_usd: 0,
            reason: Some("COUPON_NOT_ELIGIBLE".to_string()),
        }));
    }
    let tenant_cnt = state
        .store
        .count_tenant_coupon_redemptions(&coupon.coupon_id, principal.tenant_id.as_str())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if tenant_cnt >= coupon.per_tenant_limit {
        return Ok(Json(ValidateCouponResponse {
            valid: false,
            code,
            kind: Some(coupon.kind),
            bonus_credit_nano_usd: 0,
            discount_nano_usd: 0,
            reason: Some("COUPON_TENANT_LIMIT_REACHED".to_string()),
        }));
    }
    let amount = query.amount_nano_usd.unwrap_or(0).max(0);
    if coupon.min_topup_nano_usd > 0 && amount < coupon.min_topup_nano_usd {
        return Ok(Json(ValidateCouponResponse {
            valid: false,
            code,
            kind: Some(coupon.kind),
            bonus_credit_nano_usd: 0,
            discount_nano_usd: 0,
            reason: Some("COUPON_MIN_TOPUP_NOT_MET".to_string()),
        }));
    }
    let (bonus, discount) = compute_coupon_benefit_nano_usd(&coupon, amount);
    Ok(Json(ValidateCouponResponse {
        valid: true,
        code,
        kind: Some(coupon.kind),
        bonus_credit_nano_usd: bonus,
        discount_nano_usd: discount,
        reason: None,
    }))
}

/// `POST /v1/tenant/coupons/redeem`
pub async fn tenant_redeem_coupon(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RedeemCouponRequest>,
) -> Result<Json<RedeemCouponResponse>, ApiError> {
    let rid = req_id(&headers);
    let code = normalize_coupon_code(&req.code).map_err(|e| ApiError {
        status: StatusCode::BAD_REQUEST,
        body: ApiErrorResponse::new("INVALID_COUPON", e.to_string(), false, rid),
    })?;
    let now = state.ops.clock.now();
    let (redemption, new_balance) = state
        .store
        .redeem_fixed_credit_coupon_atomic(&code, &principal.tenant_id, &principal.subject, now)
        .await
        .map_err(|e| {
            let msg = e.to_string();
            let code_str = if msg.contains("COUPON_NOT_FOUND") {
                return ApiError {
                    status: StatusCode::NOT_FOUND,
                    body: ApiErrorResponse::new("COUPON_NOT_FOUND", msg, false, rid),
                };
            } else if msg.contains("COUPON_EXHAUSTED")
                || msg.contains("COUPON_TENANT_LIMIT_REACHED")
                || msg.contains("COUPON_NOT_ELIGIBLE")
                || msg.contains("COUPON_EXPIRED")
                || msg.contains("COUPON_INACTIVE")
                || msg.contains("COUPON_NOT_STARTED")
                || msg.contains("COUPON_FIRST_TIME_ONLY")
                || msg.contains("COUPON_REQUIRES_CHECKOUT")
            {
                "COUPON_REJECTED"
            } else {
                return ApiError::from_state(e, rid);
            };
            ApiError {
                status: StatusCode::BAD_REQUEST,
                body: ApiErrorResponse::new(code_str, msg, false, rid),
            }
        })?;
    Ok(Json(RedeemCouponResponse {
        redeemed: true,
        redemption: redemption_to_dto(redemption),
        new_balance_nano_usd: new_balance,
    }))
}

// ============================================================================
// 2. Live CMS (Draft / Publish / Append-Only Rollback)
// ============================================================================

/// `GET /v1/admin/cms/revisions`
pub async fn admin_list_cms_revisions(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<AdminCmsRevisionsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let revs = state
        .store
        .list_cms_revisions()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let published = revs
        .iter()
        .find(|r| r.status == "published")
        .cloned()
        .map(cms_to_dto);
    let draft = revs
        .iter()
        .find(|r| r.status == "draft")
        .cloned()
        .map(cms_to_dto);
    Ok(Json(AdminCmsRevisionsResponse {
        published,
        draft,
        history: revs.into_iter().map(cms_to_dto).collect(),
    }))
}

/// `PUT /v1/admin/cms/draft`
pub async fn admin_save_cms_draft(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<SaveCmsDraftRequest>,
) -> Result<Json<SiteCmsRevisionDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    validate_cms_content(&req.content_json, allow_loopback_cms_urls()).map_err(|e| ApiError {
        status: StatusCode::BAD_REQUEST,
        body: ApiErrorResponse::new("INVALID_CMS_CONTENT", e.to_string(), false, rid),
    })?;
    let now = state.ops.clock.now();
    let actor = resolve_actor(&headers, &principal);
    let saved = state
        .store
        .upsert_cms_draft(&req.content_json, req.change_note.trim(), &actor, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "cms.save_draft",
        None,
        Some(&saved.revision_id),
        &reason,
        None,
        Some(serde_json::json!({
            "version_seq": saved.version_seq,
            "change_note": saved.change_note,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(cms_to_dto(saved)))
}

/// `POST /v1/admin/cms/publish`
pub async fn admin_publish_cms(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<SiteCmsRevisionDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let actor = resolve_actor(&headers, &principal);
    let published = state
        .store
        .publish_cms_draft(&actor, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("NO_CMS_DRAFT", "no CMS draft to publish", false, rid),
        })?;
    // Bump platform_settings.updated_at so public cache-busting notices the publish.
    if let Ok(mut settings) = state.store.get_platform_settings(now).await {
        settings.updated_at = now;
        let _ = state.store.upsert_platform_settings(&settings).await;
    }
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "cms.publish",
        None,
        Some(&published.revision_id),
        &reason,
        None,
        Some(serde_json::json!({ "version_seq": published.version_seq })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(cms_to_dto(published)))
}

/// `POST /v1/admin/cms/revisions/{revision_id}/rollback`
pub async fn admin_rollback_cms(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(revision_id): Path<String>,
) -> Result<Json<SiteCmsRevisionDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let actor = resolve_actor(&headers, &principal);
    let rolled = state
        .store
        .rollback_cms_revision(&revision_id, &actor, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new(
                "CMS_REVISION_NOT_FOUND",
                "CMS revision not found",
                false,
                rid,
            ),
        })?;
    if let Ok(mut settings) = state.store.get_platform_settings(now).await {
        settings.updated_at = now;
        let _ = state.store.upsert_platform_settings(&settings).await;
    }
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "cms.rollback",
        None,
        Some(&rolled.revision_id),
        &reason,
        Some(serde_json::json!({ "rolled_back_from": revision_id })),
        Some(serde_json::json!({ "version_seq": rolled.version_seq })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(cms_to_dto(rolled)))
}

/// `GET /v1/public/cms`
pub async fn public_get_cms(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let published = state
        .store
        .get_published_cms()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let body = match published {
        Some(r) => PublicCmsResponse {
            version_seq: r.version_seq,
            content_json: r.content_json,
            published_at: r.published_at.map(fmt_ts),
        },
        None => PublicCmsResponse {
            version_seq: 0,
            content_json: serde_json::json!({}),
            published_at: None,
        },
    };
    let mut resp = Json(body).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=30"),
    );
    Ok(resp)
}

// ============================================================================
// 3. CMS Media Library (Magic-Byte Verified Upload -> ArtifactStore)
// ============================================================================

/// `GET /v1/admin/cms/media`
pub async fn admin_list_media(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListSiteMediaAssetsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let rows = state
        .store
        .list_media_assets()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListSiteMediaAssetsResponse {
        assets: rows.into_iter().map(media_to_dto).collect(),
    }))
}

/// `POST /v1/admin/cms/media/upload`
pub async fn admin_upload_media(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<UploadSiteMediaRequest>,
) -> Result<(StatusCode, Json<SiteMediaAssetDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let b64 = req
        .data_base64
        .trim()
        .split_once(";base64,")
        .map(|(_, rest)| rest)
        .unwrap_or(req.data_base64.trim());
    let bytes = BASE64_STANDARD.decode(b64).map_err(|_| ApiError {
        status: StatusCode::BAD_REQUEST,
        body: ApiErrorResponse::new(
            "INVALID_BASE64",
            "data_base64 must be valid base64 image data",
            false,
            rid,
        ),
    })?;
    if bytes.is_empty() || bytes.len() > MAX_MEDIA_UPLOAD_BYTES {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_MEDIA_SIZE",
                format!("decoded image must be between 1 and {MAX_MEDIA_UPLOAD_BYTES} bytes"),
                false,
                rid,
            ),
        });
    }
    let Some(content_type) = detect_safe_image_mime(&bytes) else {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "UNSUPPORTED_MEDIA_TYPE",
                "only verified PNG, JPEG, WebP, or GIF image magic bytes are allowed",
                false,
                rid,
            ),
        });
    };
    let digest_hex = hex::encode(Sha256::digest(&bytes));
    let payload_ref = state
        .artifacts
        .put_bytes(&bytes)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let storage_key = match payload_ref {
        PayloadRef::Blob { digest, .. } => digest.to_string(),
        PayloadRef::Inline { .. } => digest_hex.clone(),
    };
    let now = state.ops.clock.now();
    let rec = SiteMediaAssetRecord {
        media_id: format!("med_{}", Uuid::new_v4().simple()),
        slot_key: req
            .slot_key
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        alt_text: req.alt_text.trim().to_string(),
        content_type: content_type.to_string(),
        byte_size: bytes.len() as i64,
        sha256: digest_hex,
        storage_key,
        uploaded_by: resolve_actor(&headers, &principal),
        created_at: now,
    };
    let saved = state
        .store
        .create_media_asset(&rec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "cms.media_upload",
        None,
        Some(&saved.media_id),
        &reason,
        None,
        Some(serde_json::json!({
            "content_type": saved.content_type,
            "byte_size": saved.byte_size,
            "sha256": saved.sha256,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(media_to_dto(saved))))
}

/// `DELETE /v1/admin/cms/media/{media_id}`
pub async fn admin_delete_media(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(media_id): Path<String>,
) -> Result<Json<DeleteSiteMediaResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let deleted = state
        .store
        .delete_media_asset(&media_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("MEDIA_NOT_FOUND", "media asset not found", false, rid),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "cms.media_delete",
        None,
        Some(&media_id),
        &reason,
        Some(serde_json::json!({ "sha256": deleted.sha256 })),
        None,
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(DeleteSiteMediaResponse {
        media_id,
        deleted: true,
    }))
}

/// `GET /v1/public/media/{media_id}`
pub async fn public_get_media(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(media_id): Path<String>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let asset = state
        .store
        .get_media_asset(&media_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("MEDIA_NOT_FOUND", "media asset not found", false, rid),
        })?;
    let digest = ContentDigest::new(&asset.storage_key)
        .or_else(|_| ContentDigest::new(&asset.sha256))
        .map_err(|_| ApiError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: ApiErrorResponse::new("MEDIA_CORRUPT", "invalid stored media digest", false, rid),
        })?;
    let bytes = state
        .artifacts
        .get_bytes(&PayloadRef::Blob {
            digest,
            byte_len: asset.byte_size as u64,
            media_type: asset.content_type.clone(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut resp = (StatusCode::OK, bytes).into_response();
    if let Ok(ct) = HeaderValue::from_str(&asset.content_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    Ok(resp)
}

// ============================================================================
// 4. Status Incidents & Scheduled Maintenance
// ============================================================================

/// `GET /v1/admin/status-incidents`
pub async fn admin_list_status_incidents(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListStatusIncidentsResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let rows = state
        .store
        .list_status_incidents(false, state.ops.clock.now())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListStatusIncidentsResponse {
        incidents: rows.into_iter().map(incident_to_dto).collect(),
    }))
}

/// `POST /v1/admin/status-incidents`
pub async fn admin_create_status_incident(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateStatusIncidentRequest>,
) -> Result<(StatusCode, Json<StatusIncidentDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let title = req.title.trim();
    if title.is_empty() || title.len() > 200 {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_INCIDENT",
                "title must be 1..=200 chars",
                false,
                rid,
            ),
        });
    }
    let now = state.ops.clock.now();
    let actor = resolve_actor(&headers, &principal);
    let rec = StatusIncidentRecord {
        incident_id: format!("inc_{}", Uuid::new_v4().simple()),
        title: title.to_string(),
        message: req.message.trim().to_string(),
        severity: req.severity.trim().to_string(),
        status: req.status.trim().to_string(),
        is_maintenance: req.is_maintenance,
        affected_components: req.affected_components,
        updates: vec![serde_json::json!({
            "at": fmt_ts(now),
            "status": req.status.trim(),
            "message": req.message.trim(),
            "actor": actor,
        })],
        scheduled_start_at: parse_opt_ts(req.scheduled_start_at.as_deref(), rid)?,
        scheduled_end_at: parse_opt_ts(req.scheduled_end_at.as_deref(), rid)?,
        resolved_at: if req.status.trim() == "resolved" {
            Some(now)
        } else {
            None
        },
        created_by: actor,
        created_at: now,
        updated_at: now,
    };
    let saved = state
        .store
        .create_status_incident(&rec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "status_incident.create",
        None,
        Some(&saved.incident_id),
        &reason,
        None,
        Some(serde_json::json!({ "title": saved.title, "severity": saved.severity })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(incident_to_dto(saved))))
}

/// `PATCH /v1/admin/status-incidents/{incident_id}`
pub async fn admin_update_status_incident(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(incident_id): Path<String>,
    Json(req): Json<UpdateStatusIncidentRequest>,
) -> Result<Json<StatusIncidentDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let actor = resolve_actor(&headers, &principal);
    let updated = state
        .store
        .update_status_incident(
            &incident_id,
            req.status.as_deref(),
            req.severity.as_deref(),
            req.update_message.as_deref(),
            &actor,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("INCIDENT_NOT_FOUND", "incident not found", false, rid),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "status_incident.update",
        None,
        Some(&incident_id),
        &reason,
        None,
        Some(serde_json::json!({ "status": updated.status, "severity": updated.severity })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(incident_to_dto(updated)))
}

/// `DELETE /v1/admin/status-incidents/{incident_id}`
pub async fn admin_delete_status_incident(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(incident_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let _ = state
        .store
        .delete_status_incident(&incident_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("INCIDENT_NOT_FOUND", "incident not found", false, rid),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "status_incident.delete",
        None,
        Some(&incident_id),
        &reason,
        None,
        None,
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(serde_json::json!({
        "incident_id": incident_id,
        "deleted": true,
    })))
}

/// `GET /v1/public/status-incidents`
pub async fn public_list_status_incidents(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let rows = state
        .store
        .list_status_incidents(true, state.ops.clock.now())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut resp = Json(ListStatusIncidentsResponse {
        incidents: rows.into_iter().map(incident_to_dto).collect(),
    })
    .into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=15"),
    );
    Ok(resp)
}

// ============================================================================
// 5. Public Changelog Publisher
// ============================================================================

/// `GET /v1/admin/changelog`
pub async fn admin_list_changelog(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<PublicChangelogQuery>,
) -> Result<Json<ListChangelogResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let (rows, total) = state
        .store
        .list_changelog_entries(false, limit, offset)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (offset as u64 + rows.len() as u64) < total;
    Ok(Json(ListChangelogResponse {
        entries: rows.into_iter().map(changelog_to_dto).collect(),
        total,
        has_more,
    }))
}

/// `POST /v1/admin/changelog`
pub async fn admin_create_changelog(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateChangelogEntryRequest>,
) -> Result<(StatusCode, Json<ChangelogEntryDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let slug = req.slug.trim().to_ascii_lowercase();
    if slug.is_empty() || slug.len() > 120 {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_CHANGELOG",
                "slug must be 1..=120 chars",
                false,
                rid,
            ),
        });
    }
    let now = state.ops.clock.now();
    let rec = ChangelogEntryRecord {
        entry_id: format!("chg_{}", Uuid::new_v4().simple()),
        slug,
        version_tag: req
            .version_tag
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        title: req.title.trim().to_string(),
        category: req.category.trim().to_string(),
        summary_md: req.summary_md,
        published: req.published,
        published_at: if req.published { Some(now) } else { None },
        created_by: resolve_actor(&headers, &principal),
        created_at: now,
        updated_at: now,
    };
    let saved = state
        .store
        .create_changelog_entry(&rec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "changelog.create",
        None,
        Some(&saved.entry_id),
        &reason,
        None,
        Some(serde_json::json!({ "slug": saved.slug, "published": saved.published })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(changelog_to_dto(saved))))
}

/// `PATCH /v1/admin/changelog/{entry_id}`
pub async fn admin_update_changelog(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(entry_id): Path<String>,
    Json(req): Json<UpdateChangelogEntryRequest>,
) -> Result<Json<ChangelogEntryDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let updated = state
        .store
        .update_changelog_entry(
            &entry_id,
            req.title.as_deref(),
            req.summary_md.as_deref(),
            req.category.as_deref(),
            req.published,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("CHANGELOG_NOT_FOUND", "entry not found", false, rid),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "changelog.update",
        None,
        Some(&entry_id),
        &reason,
        None,
        Some(serde_json::json!({ "published": updated.published })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(changelog_to_dto(updated)))
}

/// `DELETE /v1/admin/changelog/{entry_id}`
pub async fn admin_delete_changelog(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(entry_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let _ = state
        .store
        .delete_changelog_entry(&entry_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new("CHANGELOG_NOT_FOUND", "entry not found", false, rid),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "changelog.delete",
        None,
        Some(&entry_id),
        &reason,
        None,
        None,
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(serde_json::json!({
        "entry_id": entry_id,
        "deleted": true,
    })))
}

/// `GET /v1/public/changelog`
pub async fn public_list_changelog(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<PublicChangelogQuery>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let offset = query.offset.unwrap_or(0);
    let (rows, total) = state
        .store
        .list_changelog_entries(true, limit, offset)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let has_more = (offset as u64 + rows.len() as u64) < total;
    let mut resp = Json(ListChangelogResponse {
        entries: rows.into_iter().map(changelog_to_dto).collect(),
        total,
        has_more,
    })
    .into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    Ok(resp)
}

// ============================================================================
// 6. Server-Authoritative Credit Packs
// ============================================================================

/// `GET /v1/admin/credit-packs`
pub async fn admin_list_credit_packs(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListCreditPacksResponse>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let rows = state
        .store
        .list_credit_packs(false)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListCreditPacksResponse {
        packs: rows.into_iter().map(pack_to_dto).collect(),
    }))
}

/// `POST /v1/admin/credit-packs`
pub async fn admin_create_credit_pack(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateCreditPackRequest>,
) -> Result<(StatusCode, Json<CreditPackDto>), ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let currency = req.currency.trim().to_ascii_uppercase();
    if currency != "USD" && currency != "INR" {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_CREDIT_PACK",
                "currency must be USD or INR",
                false,
                rid,
            ),
        });
    }
    if req.amount_minor <= 0
        || req.credit_value_nano_usd <= 0
        || !(0..=10_000).contains(&req.bonus_bps)
    {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_CREDIT_PACK",
                "amount_minor and credit_value_nano_usd must be positive; bonus_bps must be 0..=10000",
                false,
                rid,
            ),
        });
    }
    let now = state.ops.clock.now();
    let rec = CreditPackRecord {
        pack_id: format!("pack_{}", Uuid::new_v4().simple()),
        currency,
        label: req.label.trim().to_string(),
        amount_minor: req.amount_minor,
        credit_value_nano_usd: req.credit_value_nano_usd,
        bonus_bps: req.bonus_bps,
        badge_text: req.badge_text.trim().to_string(),
        sort_order: req.sort_order,
        active: req.active,
        updated_by: resolve_actor(&headers, &principal),
        updated_at: now,
    };
    let saved = state
        .store
        .create_credit_pack(&rec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "credit_pack.create",
        None,
        Some(&saved.pack_id),
        &reason,
        None,
        Some(serde_json::json!({
            "currency": saved.currency,
            "amount_minor": saved.amount_minor,
            "credit_value_nano_usd": saved.credit_value_nano_usd,
        })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(pack_to_dto(saved))))
}

/// `PATCH /v1/admin/credit-packs/{pack_id}`
pub async fn admin_update_credit_pack(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(pack_id): Path<String>,
    Json(req): Json<UpdateCreditPackRequest>,
) -> Result<Json<CreditPackDto>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let actor = resolve_actor(&headers, &principal);
    let updated = state
        .store
        .update_credit_pack(
            &pack_id,
            req.label.as_deref(),
            req.amount_minor,
            req.credit_value_nano_usd,
            req.bonus_bps,
            req.badge_text.as_deref(),
            req.sort_order,
            req.active,
            &actor,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new(
                "CREDIT_PACK_NOT_FOUND",
                "credit pack not found",
                false,
                rid,
            ),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "credit_pack.update",
        None,
        Some(&pack_id),
        &reason,
        None,
        Some(serde_json::json!({ "active": updated.active, "label": updated.label })),
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(pack_to_dto(updated)))
}

/// `DELETE /v1/admin/credit-packs/{pack_id}`
pub async fn admin_delete_credit_pack(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(pack_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let reason = extract_admin_reason(&headers, rid)?;
    let now = state.ops.clock.now();
    let _ = state
        .store
        .delete_credit_pack(&pack_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorResponse::new(
                "CREDIT_PACK_NOT_FOUND",
                "credit pack not found",
                false,
                rid,
            ),
        })?;
    audit_admin_action(
        &state,
        &headers,
        &principal,
        "credit_pack.delete",
        None,
        Some(&pack_id),
        &reason,
        None,
        None,
        now,
    )
    .await
    .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(serde_json::json!({
        "pack_id": pack_id,
        "deleted": true,
    })))
}

/// `GET /v1/public/credit-packs`
pub async fn public_list_credit_packs(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let rows = state
        .store
        .list_credit_packs(true)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut resp = Json(ListCreditPacksResponse {
        packs: rows.into_iter().map(pack_to_dto).collect(),
    })
    .into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    Ok(resp)
}

// ============================================================================
// 7. Audited Formula-Safe CSV & Cohort Exports
// ============================================================================

fn push_csv_row(out: &mut String, cells: &[&str]) {
    for (idx, c) in cells.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&csv_escape_cell(c));
    }
    out.push('\n');
}

/// `GET /v1/admin/exports/{dataset}`
pub async fn admin_export_csv(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(dataset): Path<String>,
    Query(query): Query<AdminExportQuery>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    require_global_admin(&principal, rid)?;
    let now = state.ops.clock.now();
    let limit = query.limit.unwrap_or(500).clamp(1, 5000);
    let cohort = query
        .cohort
        .as_deref()
        .unwrap_or("all")
        .trim()
        .to_ascii_lowercase();
    let ds = dataset.trim().to_ascii_lowercase();
    let mut csv = String::new();

    match ds.as_str() {
        "tenants" => {
            push_csv_row(
                &mut csv,
                &["tenant_id", "display_name", "status", "created_at"],
            );
            let tenants = state
                .store
                .list_tenants()
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            for t in tenants.into_iter().take(limit) {
                let st = format!("{:?}", t.status).to_ascii_lowercase();
                let ts = fmt_ts(t.created_at);
                push_csv_row(&mut csv, &[t.tenant_id.as_str(), &t.display_name, &st, &ts]);
            }
        }
        "members" => {
            push_csv_row(
                &mut csv,
                &[
                    "member_id",
                    "tenant_id",
                    "email",
                    "role",
                    "status",
                    "joined_at",
                ],
            );
            let page = state
                .store
                .list_admin_members_paged(&AdminMembersFilter {
                    tenant_id: None,
                    search: None,
                    role: None,
                    limit,
                    offset: 0,
                })
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            for m in page.members {
                let role = format!("{:?}", m.role).to_ascii_lowercase();
                let ts = fmt_ts(m.joined_at);
                push_csv_row(
                    &mut csv,
                    &[
                        &m.member_id,
                        m.tenant_id.as_str(),
                        &m.email,
                        &role,
                        &m.status,
                        &ts,
                    ],
                );
            }
        }
        "support_tickets" => {
            push_csv_row(
                &mut csv,
                &[
                    "ticket_id",
                    "tenant_id",
                    "user_email",
                    "category",
                    "severity",
                    "status",
                    "subject",
                    "created_at",
                ],
            );
            let (rows, _) = state
                .store
                .list_support_tickets(&SupportTicketFilter {
                    limit,
                    ..Default::default()
                })
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            for t in rows {
                let ts = fmt_ts(t.created_at);
                push_csv_row(
                    &mut csv,
                    &[
                        &t.ticket_id,
                        t.tenant_id.as_deref().unwrap_or(""),
                        &t.user_email,
                        &t.category,
                        &t.severity,
                        &t.status,
                        &t.subject,
                        &ts,
                    ],
                );
            }
        }
        "errors" => {
            push_csv_row(
                &mut csv,
                &[
                    "fingerprint",
                    "source",
                    "error_code",
                    "route",
                    "status",
                    "occurrence_count",
                    "title",
                    "last_seen_at",
                ],
            );
            let (rows, _) = state
                .store
                .list_error_groups(&ErrorGroupFilter {
                    limit,
                    ..Default::default()
                })
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            for g in rows {
                let cnt = g.occurrence_count.to_string();
                let ts = fmt_ts(g.last_seen_at);
                push_csv_row(
                    &mut csv,
                    &[
                        &g.fingerprint,
                        &g.source,
                        &g.error_code,
                        g.route.as_deref().unwrap_or(""),
                        &g.status,
                        &cnt,
                        &g.title,
                        &ts,
                    ],
                );
            }
        }
        "rate_limits" => {
            push_csv_row(
                &mut csv,
                &[
                    "event_id",
                    "tenant_id",
                    "client_ip",
                    "route",
                    "limit_kind",
                    "observed_value",
                    "limit_value",
                    "occurred_at",
                ],
            );
            let (rows, _) = state
                .store
                .list_rate_limit_events(&RateLimitEventFilter {
                    limit,
                    ..Default::default()
                })
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            for e in rows {
                let obs = e.observed_value.map(|v| v.to_string()).unwrap_or_default();
                let lim = e.limit_value.map(|v| v.to_string()).unwrap_or_default();
                let ts = fmt_ts(e.occurred_at);
                push_csv_row(
                    &mut csv,
                    &[
                        &e.event_id,
                        e.tenant_id.as_deref().unwrap_or(""),
                        e.client_ip.as_deref().unwrap_or(""),
                        e.route.as_deref().unwrap_or(""),
                        &e.limit_kind,
                        &obs,
                        &lim,
                        &ts,
                    ],
                );
            }
        }
        "coupons" => {
            push_csv_row(
                &mut csv,
                &[
                    "coupon_id",
                    "code",
                    "kind",
                    "credit_amount_nano_usd",
                    "bonus_bps",
                    "discount_bps",
                    "redeemed_count",
                    "active",
                    "created_at",
                ],
            );
            let (rows, _) = state
                .store
                .list_coupons(limit, 0)
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            for c in rows {
                let cred = c.credit_amount_nano_usd.to_string();
                let bonus = c.bonus_bps.to_string();
                let disc = c.discount_bps.to_string();
                let cnt = c.redeemed_count.to_string();
                let act = if c.active { "true" } else { "false" };
                let ts = fmt_ts(c.created_at);
                push_csv_row(
                    &mut csv,
                    &[
                        &c.coupon_id,
                        &c.code,
                        &c.kind,
                        &cred,
                        &bonus,
                        &disc,
                        &cnt,
                        act,
                        &ts,
                    ],
                );
            }
        }
        "coupon_redemptions" => {
            push_csv_row(
                &mut csv,
                &[
                    "redemption_id",
                    "coupon_id",
                    "code",
                    "tenant_id",
                    "kind",
                    "credited_nano_usd",
                    "redeemed_by",
                    "redeemed_at",
                ],
            );
            let rows = state
                .store
                .list_coupon_redemptions(None, None)
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            for r in rows.into_iter().take(limit) {
                let cred = r.credited_nano_usd.to_string();
                let ts = fmt_ts(r.redeemed_at);
                push_csv_row(
                    &mut csv,
                    &[
                        &r.redemption_id,
                        &r.coupon_id,
                        &r.code,
                        &r.tenant_id,
                        &r.kind,
                        &cred,
                        &r.redeemed_by,
                        &ts,
                    ],
                );
            }
        }
        "audit_log" => {
            push_csv_row(
                &mut csv,
                &[
                    "seq_id",
                    "entry_id",
                    "actor",
                    "action",
                    "target_tenant_id",
                    "target_resource",
                    "reason",
                    "created_at",
                ],
            );
            let rows = state
                .store
                .list_admin_audit_entries(&AdminAuditFilter {
                    limit,
                    offset: 0,
                    action: None,
                    target_tenant_id: None,
                    ascending: false,
                })
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            for a in rows {
                let seq = a.seq_id.to_string();
                let ts = fmt_ts(a.created_at);
                push_csv_row(
                    &mut csv,
                    &[
                        &seq,
                        &a.entry_id,
                        &a.actor,
                        &a.action,
                        a.target_tenant_id.as_deref().unwrap_or(""),
                        a.target_resource.as_deref().unwrap_or(""),
                        &a.reason,
                        &ts,
                    ],
                );
            }
        }
        "cohort_emails" => {
            push_csv_row(
                &mut csv,
                &["email", "label", "cohort", "tenant_id", "created_at"],
            );
            if cohort == "pilot_leads" {
                let leads = state
                    .store
                    .list_enterprise_leads(&AdminLeadFilter {
                        status: None,
                        search: None,
                        limit,
                    })
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?;
                for l in leads.into_iter().take(limit) {
                    let ts = fmt_ts(l.created_at);
                    push_csv_row(
                        &mut csv,
                        &[&l.email, &l.company_name, "pilot_leads", "", &ts],
                    );
                }
            } else {
                let tenants = state
                    .store
                    .list_tenants()
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?;
                let page = state
                    .store
                    .list_admin_members_paged(&AdminMembersFilter {
                        tenant_id: None,
                        search: None,
                        role: None,
                        limit,
                        offset: 0,
                    })
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?;
                let mut eligible = std::collections::HashSet::new();
                for t in tenants {
                    let keep = match cohort.as_str() {
                        "all" => true,
                        "active" => t.status == TenantStatus::Active,
                        "suspended" => t.status == TenantStatus::Suspended,
                        "low_balance" => state
                            .store
                            .get_or_create_credit_account(
                                &t.tenant_id,
                                state
                                    .ops
                                    .cloud_credits_enabled
                                    .load(std::sync::atomic::Ordering::Relaxed),
                                now,
                            )
                            .await
                            .map(|a| a.balance_nano_usd <= a.low_balance_threshold_nano_usd)
                            .unwrap_or(false),
                        "inactive_30d" => (now - t.created_at) >= TimeDuration::days(30),
                        _ => true,
                    };
                    if keep {
                        eligible.insert(t.tenant_id.as_str().to_string());
                    }
                }
                for m in page.members {
                    if eligible.contains(m.tenant_id.as_str()) {
                        let ts = fmt_ts(m.joined_at);
                        push_csv_row(
                            &mut csv,
                            &[&m.email, "", &cohort, m.tenant_id.as_str(), &ts],
                        );
                    }
                }
            }
        }
        _ => {
            return Err(ApiError {
                status: StatusCode::BAD_REQUEST,
                body: ApiErrorResponse::new(
                    "INVALID_DATASET",
                    format!("unsupported export dataset '{ds}'"),
                    false,
                    rid,
                ),
            });
        }
    }

    let _ = audit_admin_action(
        &state,
        &headers,
        &principal,
        "admin.export_csv",
        None,
        Some(&ds),
        &format!("exported dataset {ds} (cohort={cohort})"),
        None,
        Some(serde_json::json!({ "dataset": ds, "cohort": cohort, "limit": limit })),
        now,
    )
    .await;

    let mut resp = (StatusCode::OK, csv).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    if let Ok(disp) = HeaderValue::from_str(&format!("attachment; filename=\"orbit-{ds}.csv\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, disp);
    }
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}
